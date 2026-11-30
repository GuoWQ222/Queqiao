//! What macOS asks of the running Queqiao (Apple events): to open again, when Queqiao.app is opened while it runs (the
//! main window, as a second start does on Windows and Linux), and to open a queqiao:// link (a help invitation: the
//! main window's Help page with the help ID and code filled in, where the person presses Connect, as the help form a
//! link opens on Windows and Linux).
//!
//! macOS gives a link to the program of the app bundle that registered the scheme (the agent), also by launching it
//! with the link. So the link's handler is installed before the event loop starts (macOS hands that link over while
//! the program finishes launching), and links are kept until the program says where they go (the presence). The
//! "open again" handler is installed afterwards: AppKit installs its own when it starts, which it replaces.

use std::cell::RefCell;
use std::sync::Mutex;

use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_foundation::{NSAppleEventDescriptor, NSAppleEventManager};

/// What macOS asked for.
pub(crate) enum AppEvent {
    /// Queqiao.app was opened again.
    Reopen,
    /// A queqiao: link, as opened.
    Link(String),
}

type Sink = Box<dyn Fn(AppEvent) + Send>;

/// Where the events go, and those that came before anyone took them.
struct Events {
    sink: Option<Sink>,
    pending: Vec<AppEvent>,
}

static EVENTS: Mutex<Events> = Mutex::new(Events {
    sink: None,
    pending: Vec::new(),
});

fn deliver(event: AppEvent) {
    let mut events = EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    match &events.sink {
        Some(sink) => sink(event),
        // Links are kept for the presence; "open again" before it is there has nothing to show.
        None if matches!(event, AppEvent::Link(_)) => events.pending.push(event),
        None => {}
    }
}

/// From now on the events go to `sink` (the presence), the links that came before first.
pub(crate) fn deliver_to(sink: Sink) {
    let mut events = EVENTS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for event in std::mem::take(&mut events.pending) {
        sink(event);
    }
    events.sink = Some(sink);
}

// Apple events' four-character codes (AppleEvents.h, AERegistry.h).
const fn code(text: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*text)
}
const CORE_EVENT_CLASS: u32 = code(b"aevt");
const REOPEN_APPLICATION: u32 = code(b"rapp");
const INTERNET_EVENT_CLASS: u32 = code(b"GURL");
const GET_URL: u32 = code(b"GURL");
const DIRECT_OBJECT: u32 = code(b"----");

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and AppEvents does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "QueqiaoAppEvents"]
    struct AppEvents;

    impl AppEvents {
        #[unsafe(method(queqiaoLink:withReplyEvent:))]
        fn link(&self, event: &NSAppleEventDescriptor, _reply: &NSAppleEventDescriptor) {
            let link = event
                .paramDescriptorForKeyword(DIRECT_OBJECT)
                .and_then(|value| value.stringValue());
            if let Some(link) = link {
                deliver(AppEvent::Link(link.to_string()));
            }
        }

        #[unsafe(method(queqiaoReopen:withReplyEvent:))]
        fn reopen(&self, _event: &NSAppleEventDescriptor, _reply: &NSAppleEventDescriptor) {
            deliver(AppEvent::Reopen);
        }
    }

    unsafe impl NSObjectProtocol for AppEvents {}
);

thread_local! {
    /// The handlers' object (the main thread's), for the program's life: the event manager does not keep it.
    static HANDLER: RefCell<Option<Retained<AppEvents>>> = const { RefCell::new(None) };
}

fn handler(mtm: MainThreadMarker) -> Retained<AppEvents> {
    HANDLER.with(|handler| {
        handler
            .borrow_mut()
            .get_or_insert_with(|| {
                let this = AppEvents::alloc(mtm).set_ivars(());
                // SAFETY: NSObject's init on a freshly allocated object.
                unsafe { msg_send![super(this), init] }
            })
            .clone()
    })
}

/// The queqiao: links' handler (on the main thread, before the event loop starts).
pub(crate) fn listen_for_links(mtm: MainThreadMarker) {
    let handler = handler(mtm);
    // SAFETY: the handler answers the selector with the arguments the event manager passes; it lives on (HANDLER).
    unsafe {
        NSAppleEventManager::sharedAppleEventManager()
            .setEventHandler_andSelector_forEventClass_andEventID(
                &handler,
                sel!(queqiaoLink:withReplyEvent:),
                INTERNET_EVENT_CLASS,
                GET_URL,
            );
    }
}

/// The "open again" handler (on the main thread, once the event loop runs: it replaces AppKit's own).
pub(crate) fn listen_for_reopen(mtm: MainThreadMarker) {
    let handler = handler(mtm);
    // SAFETY: as in `listen_for_links`.
    unsafe {
        NSAppleEventManager::sharedAppleEventManager()
            .setEventHandler_andSelector_forEventClass_andEventID(
                &handler,
                sel!(queqiaoReopen:withReplyEvent:),
                CORE_EVENT_CLASS,
                REOPEN_APPLICATION,
            );
    }
}
