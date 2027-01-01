//! DITTO: Drive Index, Transfer, Tracking and Organizer.
//!
//! Indexing and searching only ever read. Copying, deleting and reorganizing live in their own
//! modules, and each one refuses to run unless its safety rules hold.

pub mod arrange;
pub mod backup;
pub mod catalog;
pub mod delete;
pub mod disk;
pub mod fingerprint;
pub mod fix;
pub mod format;
pub mod health;
pub mod jobs;
pub mod mcp;
pub mod mhl;
pub mod online;
pub mod pair;
pub mod reorg;
pub mod resolve;
pub mod safety;
pub mod scan;
pub mod sheet;
pub mod signing;
pub mod sort;
pub mod standing;
pub mod update;
pub mod util;
pub mod volumes;
