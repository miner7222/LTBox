//! Off-UI-thread worker functions, one module per operation.

pub(crate) mod advanced;
pub(crate) mod edl_transition;
pub(crate) mod flash;
pub(crate) mod konabess;
pub(crate) mod reboot;
pub(crate) mod root;
mod root_backup;
pub(crate) mod rpmb_region;
pub(crate) mod sysupdate;
pub(crate) mod transfer;
pub(crate) mod unroot;
