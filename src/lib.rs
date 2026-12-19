//! backmystack (`bms`): unified, plugin-driven backup CLI and web view.

pub mod actions;
pub mod cli;
pub mod config;
pub mod configbundle;
pub mod discovery;
pub mod engine;
pub mod error;
pub mod hooks;
pub mod plugin;
pub mod reload;
pub mod scheduler;
pub mod secrets;
pub mod service;
pub mod state;
pub mod sync;
pub mod tools;
pub mod web;
