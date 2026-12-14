//! Composer: the message input, its mode/model/thinking pickers and the
//! session config catalog those pickers switch between.

pub(crate) mod attachment;
mod attachment_input;
mod auto_compact_toggle;
pub(crate) mod autocomplete;
pub(crate) mod autocomplete_keys;
pub(crate) mod catalog;
pub(crate) mod chip_display;
pub(crate) mod chips;
pub(crate) mod clipboard_image;
pub(crate) mod config_cmds;
mod context_menu;
mod context_ring;
pub(crate) mod delivery;
pub(crate) mod draft_model;
pub(crate) mod editing;
pub(crate) mod file_index;
mod fuzzy;
#[cfg(all(feature = "godex-preview", not(target_os = "android")))]
mod godex_add;
pub(crate) mod held_queue;
pub(crate) mod history;
pub(crate) mod ime;
pub(crate) mod input;
mod keys;
mod lines;
pub(crate) mod menus;
mod noise_toggle;
pub(crate) mod pasted_text;
pub(crate) mod plan_mode;
mod plan_shortcut;
pub(crate) mod recall;
pub(crate) mod reference_view;
pub(crate) mod references;
pub(crate) mod slash;
pub(crate) mod slash_catalog;
pub(crate) mod submission_config;
pub(crate) mod text_view;
pub(crate) mod thought_cycle;
pub(crate) mod tray;
pub(crate) mod waking_send;
