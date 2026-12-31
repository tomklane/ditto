//! DITTO: Drive Index, Transfer, Tracking and Organizer.
//!
//! This version only ever reads from the drives it indexes. Everything it stores goes in its
//! own catalog on the computer.

pub mod catalog;
pub mod fingerprint;
pub mod jobs;
pub mod scan;
pub mod sheet;
pub mod update;
pub mod util;
pub mod volumes;
