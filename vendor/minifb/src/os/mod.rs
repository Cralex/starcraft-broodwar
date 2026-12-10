#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd"
))]
pub mod posix;
#[cfg(target_os = "redox")]
pub mod redox;
#[cfg(all(target_arch = "wasm32", not(target_os = "wasi")))]
pub mod wasm;
#[cfg(target_os = "wasi")]
pub mod dos;
#[cfg(target_os = "windows")]
pub mod windows;
