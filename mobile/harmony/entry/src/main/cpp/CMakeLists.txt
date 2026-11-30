# The app's native module, libqueqiao.so (napi_init.cpp): the Rust core's C interface for ArkTS, the video decoder and
# the sound. It links against the core, libqueqiao_mobile.so, which scripts/build_harmony_core.sh builds into
# entry/libs/<ABI>/ (the HAP carries it from there, next to this module).
cmake_minimum_required(VERSION 3.5.0)
project(queqiao)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
# The repository's root, for the core's header.
get_filename_component(REPO_ROOT "${CMAKE_CURRENT_SOURCE_DIR}/../../../../../.." ABSOLUTE)
set(CORE_LIBS "${CMAKE_CURRENT_SOURCE_DIR}/../../../libs/${OHOS_ARCH}")
if(NOT EXISTS "${CORE_LIBS}/libqueqiao_mobile.so")
    message(FATAL_ERROR "No core in ${CORE_LIBS}: run scripts/build_harmony_core.sh first")
endif()

add_library(queqiao SHARED napi_init.cpp video.cpp audio.cpp stream_shape.cpp)
target_include_directories(queqiao PRIVATE
    "${CMAKE_CURRENT_SOURCE_DIR}"
    "${REPO_ROOT}/crates/queqiao-mobile/include")
target_compile_options(queqiao PRIVATE -Wall -Wextra -Wno-unused-parameter)
# By its -l name (not its path), so the module needs "libqueqiao_mobile.so" and finds it next to itself.
target_link_libraries(queqiao PUBLIC
    "-L${CORE_LIBS}" queqiao_mobile
    libace_napi.z.so
    libhilog_ndk.z.so
    libnative_media_codecbase.so
    libnative_media_core.so
    libnative_media_vdec.so
    libnative_window.so
    libohaudio.so)
