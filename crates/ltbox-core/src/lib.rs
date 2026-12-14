//! `ltbox-core` — domain layer shared across LTBox crates.
//!
//! Model capabilities, firmware-file helpers (`.x` decryption, XML parsing),
//! network clients (GitHub, Lenovo), i18n and the live log sink. Every
//! fallible API returns [`Result<T>`] / [`LtboxError`].

pub mod app_paths;
pub mod connectivity;
pub mod crypto;
pub mod downloader;
pub mod error;
pub mod github;
pub mod github_relay;
pub mod i18n;
pub mod install_source;
pub mod lenovo_info;
pub mod lenovo_ota;
pub mod lenovo_qfil;
pub mod live_sink;
pub mod log_format;
pub mod model;
pub mod obf;
pub mod partition_lun;
pub mod runtime;
pub mod safe_path;
pub mod sahara_xml;
pub mod xml;

pub use error::{LtboxError, Result};

/// Send a line to the in-process log sink. It echoes to stdout only without a
/// GUI consumer, avoiding a second copy through the GUI's native pipe tap.
#[macro_export]
macro_rules! live {
    ($($arg:tt)*) => {
        $crate::live_sink::emit($crate::live_sink::Entry::info(format!($($arg)*)))
    };
}

/// Emit diagnostic detail. Saved in the full log, hidden in the normal GUI log.
#[macro_export]
macro_rules! live_debug {
    ($($arg:tt)*) => {
        $crate::live_sink::emit($crate::live_sink::Entry::debug(format!($($arg)*)))
    };
}

/// [`live!`] with a translated line: `live_tr!("Driver", "key", name = value)`
/// logs `[Driver] <text>`. Key and placeholders are those of [`tr_args!`].
#[macro_export]
macro_rules! live_tr {
    ($tag:literal, $($tr:tt)+) => {
        $crate::live!(concat!("[", $tag, "] {}"), $crate::tr_args!($($tr)+))
    };
}

/// [`live_debug!`] counterpart of [`live_tr!`].
#[macro_export]
macro_rules! live_debug_tr {
    ($tag:literal, $($tr:tt)+) => {
        $crate::live_debug!(concat!("[", $tag, "] {}"), $crate::tr_args!($($tr)+))
    };
}

/// Translate `$key` and substitute `{name}` placeholders from `name = value`
/// pairs. Each value is formatted with `Display`; pre-format floats yourself
/// (`format!("{x:.1}")`).
///
/// ```ignore
/// tr_args!("live_driver_progress_pct", name = display_name, pct = format!("{pct:>3}"))
/// ```
#[macro_export]
macro_rules! tr_args {
    ($key:expr $(, $name:ident = $val:expr)* $(,)?) => {{
        $crate::i18n::format_template(
            &$crate::i18n::tr($key),
            &[$((stringify!($name), format!("{}", $val))),*],
        )
    }};
}
