//! WP2 built-in actions, one file per family (F §1 actions, F §2
//! DefaultActionWatchdog CDP sequences). [`browser_use_actions`] lists them
//! in browser-use's registration order with their param models.

pub mod click;
pub mod done;
pub mod dropdown;
pub mod evaluate;
pub mod extract;
pub mod files;
pub mod find_elements;
pub mod find_text;
pub mod input;
pub mod keys;
pub mod nav;
pub mod pdf;
pub mod screenshot;
pub mod scroll;
pub mod search_page;
pub mod tabs;
pub mod upload;
pub mod wait;

use super::model::ParamModel;
use crate::browser::traits::{Action, ParamKind, ParamSpec};
use std::sync::Arc;

/// A `ParamSpec` in a `const` table.
pub(crate) const fn spec(
    name: &'static str,
    kind: ParamKind,
    optional: bool,
    default: Option<&'static str>,
    description: &'static str,
) -> ParamSpec {
    ParamSpec {
        name,
        kind,
        optional,
        default,
        description,
    }
}

/// Implement [`Action`] for a unit struct whose body is
/// `async fn(&ActionCtx, Map) -> BuResult<ActionResult>`.
macro_rules! bu_action {
    ($ty:ident, $name:literal, $desc:expr, $specs:expr, $terminates:expr, $body:path) => {
        pub struct $ty;
        impl crate::browser::traits::Action for $ty {
            fn name(&self) -> &'static str {
                $name
            }
            fn description(&self) -> &'static str {
                $desc
            }
            fn params(&self) -> &'static [crate::browser::traits::ParamSpec] {
                $specs
            }
            fn terminates_sequence(&self) -> bool {
                $terminates
            }
            fn run<'a>(
                &'a self,
                ctx: &'a crate::browser::traits::ActionCtx,
                params: serde_json::Map<String, serde_json::Value>,
            ) -> futures_util::future::BoxFuture<
                'a,
                Result<crate::browser::traits::ActionResult, crate::browser::traits::ActionError>,
            > {
                Box::pin(crate::browser::actions::common::run_bu($body(ctx, params)))
            }
        }
    };
}
pub(crate) use bu_action;

/// Every browser-use built-in in registration order (F §0.1), with its
/// param model. `Tools._coordinate_clicking_enabled` is false, so `click`
/// is the index-only variant.
pub fn browser_use_actions() -> Vec<(Arc<dyn Action>, ParamModel)> {
    vec![
        (Arc::new(done::Done) as Arc<dyn Action>, done::model()),
        (Arc::new(nav::Search), nav::search_model()),
        (Arc::new(nav::Navigate), nav::navigate_model()),
        (Arc::new(nav::GoBack), nav::no_params_model()),
        (Arc::new(wait::Wait), wait::model()),
        (Arc::new(click::Click), click::model()),
        (Arc::new(input::Input), input::model()),
        (Arc::new(upload::UploadFile), upload::model()),
        (Arc::new(tabs::Switch), tabs::switch_model()),
        (Arc::new(tabs::Close), tabs::close_model()),
        (Arc::new(extract::Extract), extract::model()),
        (Arc::new(search_page::SearchPage), search_page::model()),
        (Arc::new(find_elements::FindElements), find_elements::model()),
        (Arc::new(scroll::Scroll), scroll::model()),
        (Arc::new(keys::SendKeys), keys::model()),
        (Arc::new(find_text::FindText), find_text::model()),
        (Arc::new(screenshot::Screenshot), screenshot::model()),
        (Arc::new(pdf::SaveAsPdf), pdf::model()),
        (Arc::new(dropdown::DropdownOptions), dropdown::options_model()),
        (Arc::new(dropdown::SelectDropdown), dropdown::select_model()),
        (Arc::new(files::WriteFile), files::write_model()),
        (Arc::new(files::ReplaceFile), files::replace_model()),
        (Arc::new(files::ReadFile), files::read_model()),
        (Arc::new(evaluate::Evaluate), evaluate::model()),
    ]
}
