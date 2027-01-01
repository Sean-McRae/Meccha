//! The input package Raw input: the input package. Trusted Input.dispatch*
//! events, targeting via CDP box models (never page JS geometry).
//!
//! | Module | The contract |
//! |---|---|
//! | [`keys`] | `KEY_MAP`, `_PUNCT_CODE`, `_vk_for`, `_dom_key`, `_raw_key`, `valid_keys`, `_space_from_last_release`, `key_press`, `type_paced`, `key_hold`, `key_down`, `key_up` |
//! | [`windmouse`] | `_wind_mouse_path` and its constants (seedable generator) |
//! | [`mouse`] | `MOD_BITS`, `BUTTON_BITS`, `_combined_mods`, `_move_to`, `mouse_move/click/down/up/drag`, `drag_native`, `mouse_hold`, `mouse_wheel` |
//! | [`drag`] | A thing taken along, which can stand still on its way |
//! | [`hands`] | What goes on ends where it is when the person writes |
//! | [`touch`] | `touch_tap`, `touch_swipe` |
//! | [`targeting`] | `Target`, `_resolve_target`, `_node_for_index`, `_node_connected`, `_main_viewport`, `scroll_offset`, `ensure_foreground`, `_cdp`, browser-use `cdp_client_for_node` |
//! | [`frames`] | `_OOPIF_PROBE`, `_OOPIF_SESSIONS`, `_frame_world`, `frame_interactive`, `_synthetic_entry`, `_frame_target`, `_descendant_frame_ids`, `_frame_box`, `_deepest_frame_at`, `frame_act` |
//! | [`focus`] | `_key_session`, `_FOCUS_SUMMARY_JS`, `_focus_summary`, `_key_landing_report` |
//! | [`dialogs`] | `DIALOG_AUTO_ACCEPT`, `install_dialog_handler`, `reassert_dialog_handler`, `dialog_mode`, `resolve_dialog` |
//! | [`secret`] | Fields whose text is never repeated |
//! | [`press`] | What a press does, asked right before it happens |
//! | [`heard`] | Whether the page took it |
//! | [`actions`] | `make_tools`' 24 registry entries (`evaluate` override, `batch`; the `screenshot` slot is the capture package's [`ScreenshotAction`](crate::capture::shot::ScreenshotAction)) |
//! | [`stealth_timer`] | `reset_stealth_timer`, `_report_stealth_delay` |
//! | [`state`] | `_meccha_mouse_pos`, `_meccha_held_mods` |
//! | [`together`] | who holds what in a tab where several agents work |
//! | [`num`] | Python int/float arithmetic for result text |

pub mod keys;
pub mod windmouse;
pub mod mouse;
pub mod drag;
pub mod hands;
pub mod reach;
pub mod touch;
pub mod together;
pub mod targeting;
pub mod frames;
pub mod focus;
pub mod dialogs;
pub mod ground;
pub mod secret;
pub mod press;
pub mod heard;
pub mod actions;
pub mod stealth_timer;
pub mod state;
pub mod num;

pub use actions::{input_actions, BrowserAction, BROWSER_ACTION_NAMES, WINDMOUSE_ACTIONS};
pub use dialogs::{
    closed_popup_messages, install_dialog_handler, last_dialog, pending_dialog,
    reassert_dialog_handler,
};
pub use frames::{frame_act, frame_interactive, frame_world};
pub use keys::valid_keys;
pub use stealth_timer::{reset_stealth_timer, StealthAccumulator};
pub use targeting::{ensure_foreground, link_capture, main_viewport, resolve_target, scroll_offset, InputBoxResolver, Target};
