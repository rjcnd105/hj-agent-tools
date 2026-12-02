//! hj-desk core: tickets, branches, worktrees, pull requests and agents joined
//! into work items, and every action on them planned as data. No UI in here.

pub mod action;
pub mod auto_work;
pub mod automation;
pub mod cli;
pub mod config;
pub mod diff;
pub mod exec;
pub mod feed;
pub mod fixture;
pub mod forge;
pub mod git;
pub mod herdr;
pub mod packet;
pub mod review;
pub mod run;
pub mod store;
pub mod ticket;
pub mod time;
pub mod undo;
pub mod watch;
pub mod workitem;
