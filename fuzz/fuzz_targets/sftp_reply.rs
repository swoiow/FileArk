//! An SFTP server's reply packet: it parses or is refused, never panics, and a listed name that is kept stays one
//! step inside the folder it is copied to.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(init: fm_fuzz::init!(), |data: &[u8]| fm_core::fuzz::sftp_reply(data));
