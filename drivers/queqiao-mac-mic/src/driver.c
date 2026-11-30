// Queqiao virtual microphone for macOS: an AudioServerPlugIn (loaded by coreaudiod) with two devices on one clock.
//
//   "Queqiao Microphone" (UID QueqiaoMicrophone): an input device programs record from, like any microphone.
//   "Queqiao Microphone Feed" (UID QueqiaoMicrophoneFeed): an output device hidden from every list (it can never be
//   the default output, so the Mac's own sound never lands in it by mistake); the agent finds it by its UID and
//   plays the viewer's microphone into it (queqiao-audio's Player, as into any output).
//
// What the feed's IO cycle writes at sample time T goes into a ring at T; the microphone's IO cycle reads the ring at
// its own sample time and clears what it read, so a feed that stops leaves silence, not an echo of the ring. Both
// devices share one zero time stamp (one anchor, one period), so their sample times are the same clock: output
// times run ahead of now and input times behind it, which gives the microphone about two IO buffers of delay.
// The audio moves inside coreaudiod, through the HAL's own shared IO buffers: no shared memory of ours, no Mach
// service, nothing the plug-in sandbox would have to allow.
//
// Written from Apple's AudioServerPlugIn.h documentation. 48 kHz stereo 32-bit float only.
//
// Copyright (c) 2026 GuoWQ222. Part of Queqiao; see the LICENSE file of the Queqiao repository.

#include <CoreAudio/AudioServerPlugIn.h>
#include <CoreFoundation/CoreFoundation.h>
#include <mach/mach_time.h>
#include <stdatomic.h>
#include <string.h>

// Objects.
enum {
    kObjectPlugIn = kAudioObjectPlugInObject,
    kObjectMicrophone = 2,
    kObjectMicrophoneStream = 3,
    kObjectFeed = 4,
    kObjectFeedStream = 5,
};

#define kSampleRate 48000.0
#define kChannels 2
#define kBytesPerFrame (kChannels * sizeof(Float32))
// The zero time stamp period and the ring's length, in frames (about 340 ms).
#define kRingFrames 16384u

#define kManufacturer CFSTR("Queqiao")
#define kMicrophoneName CFSTR("Queqiao Microphone")
#define kMicrophoneUID CFSTR("QueqiaoMicrophone")
#define kFeedName CFSTR("Queqiao Microphone Feed")
#define kFeedUID CFSTR("QueqiaoMicrophoneFeed")
#define kModelUID CFSTR("QueqiaoMicrophoneModel")

static AudioServerPlugInHostRef gHost = NULL;
static atomic_uint gReferences = 1;

// The clock: host ticks per frame, the anchor shared by both devices, and how many IO clients run.
static Float64 gTicksPerFrame = 0;
static _Atomic UInt64 gAnchor = 0;
static atomic_uint gRunning = 0;
static atomic_uint gMicrophoneRunning = 0;
static atomic_uint gFeedRunning = 0;

static Float32 gRing[kRingFrames * kChannels];
// The sample time up to which the feed has written: the microphone reads only what is newer than one ring ago.
static _Atomic UInt64 gWrittenUntil = 0;

// ---- The interface (COM-style, as CFPlugIn wants) ----

static HRESULT QueryInterface(void* driver, REFIID uuid, LPVOID* out);
static ULONG AddRef(void* driver);
static ULONG Release(void* driver);
static OSStatus Initialize(AudioServerPlugInDriverRef driver, AudioServerPlugInHostRef host);
static OSStatus CreateDevice(AudioServerPlugInDriverRef driver, CFDictionaryRef description,
                             const AudioServerPlugInClientInfo* client, AudioObjectID* outDevice);
static OSStatus DestroyDevice(AudioServerPlugInDriverRef driver, AudioObjectID device);
static OSStatus AddDeviceClient(AudioServerPlugInDriverRef driver, AudioObjectID device,
                                const AudioServerPlugInClientInfo* client);
static OSStatus RemoveDeviceClient(AudioServerPlugInDriverRef driver, AudioObjectID device,
                                   const AudioServerPlugInClientInfo* client);
static OSStatus PerformDeviceConfigurationChange(AudioServerPlugInDriverRef driver, AudioObjectID device,
                                                 UInt64 action, void* info);
static OSStatus AbortDeviceConfigurationChange(AudioServerPlugInDriverRef driver, AudioObjectID device,
                                               UInt64 action, void* info);
static Boolean HasProperty(AudioServerPlugInDriverRef driver, AudioObjectID object, pid_t client,
                           const AudioObjectPropertyAddress* address);
static OSStatus IsPropertySettable(AudioServerPlugInDriverRef driver, AudioObjectID object, pid_t client,
                                   const AudioObjectPropertyAddress* address, Boolean* outSettable);
static OSStatus GetPropertyDataSize(AudioServerPlugInDriverRef driver, AudioObjectID object, pid_t client,
                                    const AudioObjectPropertyAddress* address, UInt32 qualifierSize,
                                    const void* qualifier, UInt32* outSize);
static OSStatus GetPropertyData(AudioServerPlugInDriverRef driver, AudioObjectID object, pid_t client,
                                const AudioObjectPropertyAddress* address, UInt32 qualifierSize,
                                const void* qualifier, UInt32 inSize, UInt32* outSize, void* outData);
static OSStatus SetPropertyData(AudioServerPlugInDriverRef driver, AudioObjectID object, pid_t client,
                                const AudioObjectPropertyAddress* address, UInt32 qualifierSize,
                                const void* qualifier, UInt32 inSize, const void* inData);
static OSStatus StartIO(AudioServerPlugInDriverRef driver, AudioObjectID device, UInt32 client);
static OSStatus StopIO(AudioServerPlugInDriverRef driver, AudioObjectID device, UInt32 client);
static OSStatus GetZeroTimeStamp(AudioServerPlugInDriverRef driver, AudioObjectID device, UInt32 client,
                                 Float64* outSampleTime, UInt64* outHostTime, UInt64* outSeed);
static OSStatus WillDoIOOperation(AudioServerPlugInDriverRef driver, AudioObjectID device, UInt32 client,
                                  UInt32 operation, Boolean* outWillDo, Boolean* outInPlace);
static OSStatus BeginIOOperation(AudioServerPlugInDriverRef driver, AudioObjectID device, UInt32 client,
                                 UInt32 operation, UInt32 frames, const AudioServerPlugInIOCycleInfo* cycle);
static OSStatus DoIOOperation(AudioServerPlugInDriverRef driver, AudioObjectID device, AudioObjectID stream,
                              UInt32 client, UInt32 operation, UInt32 frames,
                              const AudioServerPlugInIOCycleInfo* cycle, void* mainBuffer, void* secondaryBuffer);
static OSStatus EndIOOperation(AudioServerPlugInDriverRef driver, AudioObjectID device, UInt32 client,
                               UInt32 operation, UInt32 frames, const AudioServerPlugInIOCycleInfo* cycle);

static AudioServerPlugInDriverInterface gInterface = {
    NULL,
    QueryInterface,
    AddRef,
    Release,
    Initialize,
    CreateDevice,
    DestroyDevice,
    AddDeviceClient,
    RemoveDeviceClient,
    PerformDeviceConfigurationChange,
    AbortDeviceConfigurationChange,
    HasProperty,
    IsPropertySettable,
    GetPropertyDataSize,
    GetPropertyData,
    SetPropertyData,
    StartIO,
    StopIO,
    GetZeroTimeStamp,
    WillDoIOOperation,
    BeginIOOperation,
    DoIOOperation,
    EndIOOperation,
};
static AudioServerPlugInDriverInterface* gInterfacePointer = &gInterface;
static AudioServerPlugInDriverRef gDriver = &gInterfacePointer;

// The factory named in Info.plist (CFPlugInFactories): coreaudiod asks it for the AudioServerPlugIn type.
void* QueqiaoMicrophoneCreate(CFAllocatorRef allocator, CFUUIDRef requestedType);

void* QueqiaoMicrophoneCreate(CFAllocatorRef allocator, CFUUIDRef requestedType) {
    (void)allocator;
    if (!CFEqual(requestedType, kAudioServerPlugInTypeUUID)) {
        return NULL;
    }
    return gDriver;
}

static HRESULT QueryInterface(void* driver, REFIID uuid, LPVOID* out) {
    if (driver != gDriver || out == NULL) {
        return kAudioHardwareBadObjectError;
    }
    CFUUIDRef requested = CFUUIDCreateFromUUIDBytes(NULL, uuid);
    if (requested == NULL) {
        return kAudioHardwareIllegalOperationError;
    }
    HRESULT result = E_NOINTERFACE;
    if (CFEqual(requested, IUnknownUUID) || CFEqual(requested, kAudioServerPlugInDriverInterfaceUUID)) {
        atomic_fetch_add(&gReferences, 1);
        *out = gDriver;
        result = S_OK;
    }
    CFRelease(requested);
    return result;
}

static ULONG AddRef(void* driver) {
    if (driver != gDriver) {
        return 0;
    }
    return atomic_fetch_add(&gReferences, 1) + 1;
}

static ULONG Release(void* driver) {
    if (driver != gDriver) {
        return 0;
    }
    // The driver is static: it is never freed, the count only kept.
    unsigned int before = atomic_load(&gReferences);
    while (before > 0 && !atomic_compare_exchange_weak(&gReferences, &before, before - 1)) {
    }
    return before > 0 ? before - 1 : 0;
}

static OSStatus Initialize(AudioServerPlugInDriverRef driver, AudioServerPlugInHostRef host) {
    if (driver != gDriver) {
        return kAudioHardwareBadObjectError;
    }
    gHost = host;
    mach_timebase_info_data_t timebase;
    mach_timebase_info(&timebase);
    // Host ticks are timebase.numer / timebase.denom nanoseconds.
    Float64 ticksPerSecond = 1.0e9 * (Float64)timebase.denom / (Float64)timebase.numer;
    gTicksPerFrame = ticksPerSecond / kSampleRate;
    return kAudioHardwareNoError;
}

// Devices are fixed, not made on request.
static OSStatus CreateDevice(AudioServerPlugInDriverRef driver, CFDictionaryRef description,
                             const AudioServerPlugInClientInfo* client, AudioObjectID* outDevice) {
    (void)driver;
    (void)description;
    (void)client;
    (void)outDevice;
    return kAudioHardwareUnsupportedOperationError;
}

static OSStatus DestroyDevice(AudioServerPlugInDriverRef driver, AudioObjectID device) {
    (void)driver;
    (void)device;
    return kAudioHardwareUnsupportedOperationError;
}

static OSStatus AddDeviceClient(AudioServerPlugInDriverRef driver, AudioObjectID device,
                                const AudioServerPlugInClientInfo* client) {
    (void)client;
    if (driver != gDriver || (device != kObjectMicrophone && device != kObjectFeed)) {
        return kAudioHardwareBadObjectError;
    }
    return kAudioHardwareNoError;
}

static OSStatus RemoveDeviceClient(AudioServerPlugInDriverRef driver, AudioObjectID device,
                                   const AudioServerPlugInClientInfo* client) {
    return AddDeviceClient(driver, device, client);
}

static OSStatus PerformDeviceConfigurationChange(AudioServerPlugInDriverRef driver, AudioObjectID device,
                                                 UInt64 action, void* info) {
    (void)action;
    (void)info;
    if (driver != gDriver || (device != kObjectMicrophone && device != kObjectFeed)) {
        return kAudioHardwareBadObjectError;
    }
    return kAudioHardwareNoError;
}

static OSStatus AbortDeviceConfigurationChange(AudioServerPlugInDriverRef driver, AudioObjectID device,
                                               UInt64 action, void* info) {
    return PerformDeviceConfigurationChange(driver, device, action, info);
}

// ---- Properties ----

static AudioStreamBasicDescription Format(void) {
    AudioStreamBasicDescription format;
    memset(&format, 0, sizeof(format));
    format.mSampleRate = kSampleRate;
    format.mFormatID = kAudioFormatLinearPCM;
    format.mFormatFlags = kAudioFormatFlagIsFloat | kAudioFormatFlagsNativeEndian | kAudioFormatFlagIsPacked;
    format.mBytesPerPacket = kBytesPerFrame;
    format.mFramesPerPacket = 1;
    format.mBytesPerFrame = kBytesPerFrame;
    format.mChannelsPerFrame = kChannels;
    format.mBitsPerChannel = 32;
    return format;
}

static Boolean IsDevice(AudioObjectID object) {
    return object == kObjectMicrophone || object == kObjectFeed;
}

static Boolean IsStream(AudioObjectID object) {
    return object == kObjectMicrophoneStream || object == kObjectFeedStream;
}

// A property's value: written to `out` when it has room (`room` bytes), its size returned in `size`. One place for
// HasProperty, GetPropertyDataSize and GetPropertyData, so they never disagree.
typedef struct {
    void* out;
    UInt32 room;
    UInt32 size;
} Answer;

static OSStatus Put(Answer* answer, const void* value, UInt32 size) {
    answer->size = size;
    if (answer->out == NULL || size == 0) {
        return kAudioHardwareNoError;
    }
    if (answer->room < size) {
        return kAudioHardwareBadPropertySizeError;
    }
    memcpy(answer->out, value, size);
    return kAudioHardwareNoError;
}

static OSStatus PutUInt32(Answer* answer, UInt32 value) {
    return Put(answer, &value, sizeof(value));
}

static OSStatus PutString(Answer* answer, CFStringRef value) {
    // The caller releases what it gets; string constants do not mind.
    return Put(answer, &value, sizeof(value));
}

// A list of object ids: as many as fit when writing.
static OSStatus PutIDs(Answer* answer, const AudioObjectID* ids, UInt32 count) {
    if (answer->out != NULL) {
        UInt32 fits = answer->room / (UInt32)sizeof(AudioObjectID);
        if (fits < count) {
            count = fits;
        }
    }
    return Put(answer, ids, count * (UInt32)sizeof(AudioObjectID));
}

static OSStatus PlugInProperty(const AudioObjectPropertyAddress* address, UInt32 qualifierSize,
                               const void* qualifier, Answer* answer) {
    static const AudioObjectID devices[] = {kObjectMicrophone, kObjectFeed};
    switch (address->mSelector) {
    case kAudioObjectPropertyBaseClass:
        return PutUInt32(answer, kAudioObjectClassID);
    case kAudioObjectPropertyClass:
        return PutUInt32(answer, kAudioPlugInClassID);
    case kAudioObjectPropertyOwner:
        return PutUInt32(answer, kAudioObjectUnknown);
    case kAudioObjectPropertyManufacturer:
        return PutString(answer, kManufacturer);
    case kAudioObjectPropertyOwnedObjects:
    case kAudioPlugInPropertyDeviceList:
        return PutIDs(answer, devices, 2);
    case kAudioPlugInPropertyTranslateUIDToDevice: {
        AudioObjectID found = kAudioObjectUnknown;
        if (qualifierSize == sizeof(CFStringRef) && qualifier != NULL) {
            CFStringRef uid = *(const CFStringRef*)qualifier;
            if (uid != NULL && CFStringCompare(uid, kMicrophoneUID, 0) == kCFCompareEqualTo) {
                found = kObjectMicrophone;
            } else if (uid != NULL && CFStringCompare(uid, kFeedUID, 0) == kCFCompareEqualTo) {
                found = kObjectFeed;
            }
        }
        return PutUInt32(answer, found);
    }
    case kAudioPlugInPropertyResourceBundle:
        return PutString(answer, CFSTR(""));
    default:
        return kAudioHardwareUnknownPropertyError;
    }
}

static OSStatus DeviceProperty(AudioObjectID device, const AudioObjectPropertyAddress* address, Answer* answer) {
    Boolean microphone = device == kObjectMicrophone;
    AudioObjectID stream = microphone ? kObjectMicrophoneStream : kObjectFeedStream;
    // The scope the device's stream is in.
    AudioObjectPropertyScope own = microphone ? kAudioObjectPropertyScopeInput : kAudioObjectPropertyScopeOutput;
    switch (address->mSelector) {
    case kAudioObjectPropertyBaseClass:
        return PutUInt32(answer, kAudioObjectClassID);
    case kAudioObjectPropertyClass:
        return PutUInt32(answer, kAudioDeviceClassID);
    case kAudioObjectPropertyOwner:
        return PutUInt32(answer, kObjectPlugIn);
    case kAudioObjectPropertyName:
        return PutString(answer, microphone ? kMicrophoneName : kFeedName);
    case kAudioObjectPropertyManufacturer:
        return PutString(answer, kManufacturer);
    case kAudioObjectPropertyOwnedObjects:
    case kAudioDevicePropertyStreams:
        if (address->mScope == kAudioObjectPropertyScopeGlobal || address->mScope == own) {
            return PutIDs(answer, &stream, 1);
        }
        return PutIDs(answer, NULL, 0);
    case kAudioObjectPropertyControlList:
        return PutIDs(answer, NULL, 0);
    case kAudioDevicePropertyDeviceUID:
        return PutString(answer, microphone ? kMicrophoneUID : kFeedUID);
    case kAudioDevicePropertyModelUID:
        return PutString(answer, kModelUID);
    case kAudioDevicePropertyTransportType:
        return PutUInt32(answer, kAudioDeviceTransportTypeVirtual);
    case kAudioDevicePropertyRelatedDevices:
        return PutIDs(answer, &device, 1);
    case kAudioDevicePropertyClockDomain:
        return PutUInt32(answer, 0);
    case kAudioDevicePropertyDeviceIsAlive:
        return PutUInt32(answer, 1);
    case kAudioDevicePropertyDeviceIsRunning:
        return PutUInt32(answer, atomic_load(microphone ? &gMicrophoneRunning : &gFeedRunning) > 0);
    case kAudioDevicePropertyDeviceCanBeDefaultDevice:
        // The microphone may be chosen as the Mac's input; the feed never as its output.
        return PutUInt32(answer, microphone && address->mScope != kAudioObjectPropertyScopeOutput);
    case kAudioDevicePropertyDeviceCanBeDefaultSystemDevice:
        return PutUInt32(answer, 0);
    case kAudioDevicePropertyIsHidden:
        return PutUInt32(answer, !microphone);
    case kAudioDevicePropertyLatency:
    case kAudioDevicePropertySafetyOffset:
        return PutUInt32(answer, 0);
    case kAudioDevicePropertyNominalSampleRate: {
        Float64 rate = kSampleRate;
        return Put(answer, &rate, sizeof(rate));
    }
    case kAudioDevicePropertyAvailableNominalSampleRates: {
        AudioValueRange range = {kSampleRate, kSampleRate};
        return Put(answer, &range, sizeof(range));
    }
    case kAudioDevicePropertyZeroTimeStampPeriod:
        return PutUInt32(answer, kRingFrames);
    case kAudioDevicePropertyPreferredChannelsForStereo: {
        UInt32 channels[2] = {1, 2};
        return Put(answer, channels, sizeof(channels));
    }
    default:
        return kAudioHardwareUnknownPropertyError;
    }
}

static OSStatus StreamProperty(AudioObjectID stream, const AudioObjectPropertyAddress* address, Answer* answer) {
    Boolean microphone = stream == kObjectMicrophoneStream;
    AudioStreamBasicDescription format = Format();
    switch (address->mSelector) {
    case kAudioObjectPropertyBaseClass:
        return PutUInt32(answer, kAudioObjectClassID);
    case kAudioObjectPropertyClass:
        return PutUInt32(answer, kAudioStreamClassID);
    case kAudioObjectPropertyOwner:
        return PutUInt32(answer, microphone ? kObjectMicrophone : kObjectFeed);
    case kAudioObjectPropertyOwnedObjects:
        return PutIDs(answer, NULL, 0);
    case kAudioStreamPropertyIsActive:
        return PutUInt32(answer, 1);
    case kAudioStreamPropertyDirection:
        // 1: input, 0: output.
        return PutUInt32(answer, microphone ? 1 : 0);
    case kAudioStreamPropertyTerminalType:
        return PutUInt32(answer, microphone ? kAudioStreamTerminalTypeMicrophone : kAudioStreamTerminalTypeSpeaker);
    case kAudioStreamPropertyStartingChannel:
        return PutUInt32(answer, 1);
    case kAudioStreamPropertyLatency:
        return PutUInt32(answer, 0);
    case kAudioStreamPropertyVirtualFormat:
    case kAudioStreamPropertyPhysicalFormat:
        return Put(answer, &format, sizeof(format));
    case kAudioStreamPropertyAvailableVirtualFormats:
    case kAudioStreamPropertyAvailablePhysicalFormats: {
        AudioStreamRangedDescription ranged;
        memset(&ranged, 0, sizeof(ranged));
        ranged.mFormat = format;
        ranged.mSampleRateRange.mMinimum = kSampleRate;
        ranged.mSampleRateRange.mMaximum = kSampleRate;
        return Put(answer, &ranged, sizeof(ranged));
    }
    default:
        return kAudioHardwareUnknownPropertyError;
    }
}

static OSStatus Property(AudioServerPlugInDriverRef driver, AudioObjectID object,
                         const AudioObjectPropertyAddress* address, UInt32 qualifierSize, const void* qualifier,
                         Answer* answer) {
    if (driver != gDriver || address == NULL) {
        return kAudioHardwareBadObjectError;
    }
    if (object == kObjectPlugIn) {
        return PlugInProperty(address, qualifierSize, qualifier, answer);
    }
    if (IsDevice(object)) {
        return DeviceProperty(object, address, answer);
    }
    if (IsStream(object)) {
        return StreamProperty(object, address, answer);
    }
    return kAudioHardwareBadObjectError;
}

static Boolean HasProperty(AudioServerPlugInDriverRef driver, AudioObjectID object, pid_t client,
                           const AudioObjectPropertyAddress* address) {
    (void)client;
    Answer answer = {NULL, 0, 0};
    return Property(driver, object, address, 0, NULL, &answer) == kAudioHardwareNoError;
}

static OSStatus IsPropertySettable(AudioServerPlugInDriverRef driver, AudioObjectID object, pid_t client,
                                   const AudioObjectPropertyAddress* address, Boolean* outSettable) {
    (void)client;
    Answer answer = {NULL, 0, 0};
    OSStatus status = Property(driver, object, address, 0, NULL, &answer);
    if (status != kAudioHardwareNoError) {
        return status;
    }
    if (outSettable == NULL) {
        return kAudioHardwareIllegalOperationError;
    }
    // Nothing can be changed: one rate, one format, always active.
    *outSettable = false;
    return kAudioHardwareNoError;
}

static OSStatus GetPropertyDataSize(AudioServerPlugInDriverRef driver, AudioObjectID object, pid_t client,
                                    const AudioObjectPropertyAddress* address, UInt32 qualifierSize,
                                    const void* qualifier, UInt32* outSize) {
    (void)client;
    if (outSize == NULL) {
        return kAudioHardwareIllegalOperationError;
    }
    Answer answer = {NULL, 0, 0};
    OSStatus status = Property(driver, object, address, qualifierSize, qualifier, &answer);
    *outSize = answer.size;
    return status;
}

static OSStatus GetPropertyData(AudioServerPlugInDriverRef driver, AudioObjectID object, pid_t client,
                                const AudioObjectPropertyAddress* address, UInt32 qualifierSize,
                                const void* qualifier, UInt32 inSize, UInt32* outSize, void* outData) {
    (void)client;
    if (outSize == NULL || outData == NULL) {
        return kAudioHardwareIllegalOperationError;
    }
    Answer answer = {outData, inSize, 0};
    OSStatus status = Property(driver, object, address, qualifierSize, qualifier, &answer);
    *outSize = status == kAudioHardwareNoError ? answer.size : 0;
    return status;
}

static OSStatus SetPropertyData(AudioServerPlugInDriverRef driver, AudioObjectID object, pid_t client,
                                const AudioObjectPropertyAddress* address, UInt32 qualifierSize,
                                const void* qualifier, UInt32 inSize, const void* inData) {
    (void)client;
    (void)inSize;
    (void)inData;
    Answer answer = {NULL, 0, 0};
    OSStatus status = Property(driver, object, address, qualifierSize, qualifier, &answer);
    return status == kAudioHardwareNoError ? kAudioHardwareUnsupportedOperationError : status;
}

// ---- IO ----

// Tells the host that a device started or stopped running.
static void RunningChanged(AudioObjectID device) {
    if (gHost == NULL) {
        return;
    }
    // Element 0 is the main element (kAudioObjectPropertyElementMain, named so from macOS 12 on).
    AudioObjectPropertyAddress address = {kAudioDevicePropertyDeviceIsRunning, kAudioObjectPropertyScopeGlobal, 0};
    (*gHost).PropertiesChanged(gHost, device, 1, &address);
}

static OSStatus StartIO(AudioServerPlugInDriverRef driver, AudioObjectID device, UInt32 client) {
    (void)client;
    if (driver != gDriver || !IsDevice(device)) {
        return kAudioHardwareBadObjectError;
    }
    // The first client of either device sets the shared clock going; the ring starts silent.
    if (atomic_fetch_add(&gRunning, 1) == 0) {
        memset(gRing, 0, sizeof(gRing));
        atomic_store(&gWrittenUntil, 0);
        atomic_store(&gAnchor, mach_absolute_time());
    }
    if (atomic_fetch_add(device == kObjectMicrophone ? &gMicrophoneRunning : &gFeedRunning, 1) == 0) {
        RunningChanged(device);
    }
    return kAudioHardwareNoError;
}

static OSStatus StopIO(AudioServerPlugInDriverRef driver, AudioObjectID device, UInt32 client) {
    (void)client;
    if (driver != gDriver || !IsDevice(device)) {
        return kAudioHardwareBadObjectError;
    }
    atomic_uint* running = device == kObjectMicrophone ? &gMicrophoneRunning : &gFeedRunning;
    if (atomic_load(running) > 0 && atomic_fetch_sub(running, 1) == 1) {
        RunningChanged(device);
    }
    if (atomic_load(&gRunning) > 0) {
        atomic_fetch_sub(&gRunning, 1);
    }
    return kAudioHardwareNoError;
}

static OSStatus GetZeroTimeStamp(AudioServerPlugInDriverRef driver, AudioObjectID device, UInt32 client,
                                 Float64* outSampleTime, UInt64* outHostTime, UInt64* outSeed) {
    (void)client;
    if (driver != gDriver || !IsDevice(device)) {
        return kAudioHardwareBadObjectError;
    }
    // Whole periods since the anchor: the sample time and host time of the latest one.
    UInt64 anchor = atomic_load(&gAnchor);
    Float64 ticksPerPeriod = gTicksPerFrame * kRingFrames;
    UInt64 periods = ticksPerPeriod > 0 ? (UInt64)((Float64)(mach_absolute_time() - anchor) / ticksPerPeriod) : 0;
    *outSampleTime = (Float64)(periods * kRingFrames);
    *outHostTime = anchor + (UInt64)((Float64)periods * ticksPerPeriod);
    *outSeed = 1;
    return kAudioHardwareNoError;
}

static OSStatus WillDoIOOperation(AudioServerPlugInDriverRef driver, AudioObjectID device, UInt32 client,
                                  UInt32 operation, Boolean* outWillDo, Boolean* outInPlace) {
    (void)client;
    if (driver != gDriver || !IsDevice(device) || outWillDo == NULL || outInPlace == NULL) {
        return kAudioHardwareBadObjectError;
    }
    *outWillDo = (device == kObjectMicrophone && operation == kAudioServerPlugInIOOperationReadInput) ||
                 (device == kObjectFeed && operation == kAudioServerPlugInIOOperationWriteMix);
    *outInPlace = true;
    return kAudioHardwareNoError;
}

static OSStatus BeginIOOperation(AudioServerPlugInDriverRef driver, AudioObjectID device, UInt32 client,
                                 UInt32 operation, UInt32 frames, const AudioServerPlugInIOCycleInfo* cycle) {
    (void)client;
    (void)operation;
    (void)frames;
    (void)cycle;
    return driver == gDriver && IsDevice(device) ? kAudioHardwareNoError : kAudioHardwareBadObjectError;
}

static OSStatus EndIOOperation(AudioServerPlugInDriverRef driver, AudioObjectID device, UInt32 client,
                               UInt32 operation, UInt32 frames, const AudioServerPlugInIOCycleInfo* cycle) {
    return BeginIOOperation(driver, device, client, operation, frames, cycle);
}

// Frames [first, first + count) of the ring, in at most two pieces (it wraps): calls `piece` for each.
typedef void (*Piece)(Float32* ring, Float32* buffer, UInt32 frames);

static void EachPiece(Float64 sampleTime, UInt32 count, Float32* buffer, Piece piece) {
    UInt64 time = sampleTime > 0 ? (UInt64)sampleTime : 0;
    UInt32 at = (UInt32)(time % kRingFrames);
    UInt32 done = 0;
    while (done < count) {
        UInt32 run = count - done;
        if (run > kRingFrames - at) {
            run = kRingFrames - at;
        }
        piece(&gRing[at * kChannels], &buffer[done * kChannels], run);
        done += run;
        at = (at + run) % kRingFrames;
    }
}

static void ReadAndClear(Float32* ring, Float32* buffer, UInt32 frames) {
    memcpy(buffer, ring, frames * kBytesPerFrame);
    memset(ring, 0, frames * kBytesPerFrame);
}

static void Write(Float32* ring, Float32* buffer, UInt32 frames) {
    memcpy(ring, buffer, frames * kBytesPerFrame);
}

static OSStatus DoIOOperation(AudioServerPlugInDriverRef driver, AudioObjectID device, AudioObjectID stream,
                              UInt32 client, UInt32 operation, UInt32 frames,
                              const AudioServerPlugInIOCycleInfo* cycle, void* mainBuffer, void* secondaryBuffer) {
    (void)client;
    (void)secondaryBuffer;
    if (driver != gDriver || !IsDevice(device) || !IsStream(stream) || cycle == NULL || mainBuffer == NULL) {
        return kAudioHardwareBadObjectError;
    }
    if (frames > kRingFrames) {
        frames = kRingFrames;
    }
    if (operation == kAudioServerPlugInIOOperationReadInput && device == kObjectMicrophone) {
        Float64 time = cycle->mInputTime.mSampleTime;
        UInt64 start = time > 0 ? (UInt64)time : 0;
        UInt64 written = atomic_load(&gWrittenUntil);
        EachPiece(time, frames, (Float32*)mainBuffer, ReadAndClear);
        // Not written by the feed within the last ring (it stopped, or has not begun): silence, not old sound.
        if (start + frames > written || start + kRingFrames < written) {
            memset(mainBuffer, 0, frames * kBytesPerFrame);
        }
    } else if (operation == kAudioServerPlugInIOOperationWriteMix && device == kObjectFeed) {
        Float64 time = cycle->mOutputTime.mSampleTime;
        EachPiece(time, frames, (Float32*)mainBuffer, Write);
        UInt64 end = (time > 0 ? (UInt64)time : 0) + frames;
        if (end > atomic_load(&gWrittenUntil)) {
            atomic_store(&gWrittenUntil, end);
        }
    }
    return kAudioHardwareNoError;
}
