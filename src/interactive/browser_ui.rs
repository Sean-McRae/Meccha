//! `/browser`: whether the browser keeps logins, and forgetting them.

use super::*;
use crate::browser::kept;

pub(crate) const SUBCOMMANDS: &[(&str, &str)] = &[
    ("private", "A throw-away profile for the rest of this session: nothing is kept"),
    ("keep", "Keep logins again"),
    ("forget", "Delete every login, cookie and site data kept so far"),
];

/// `/browser [private|keep|forget]`.
pub(crate) async fn browser_command(args: &str, color: bool) -> Result<()> {
    let dir = crate::tools::browser::logins_dir();
    match args.trim() {
        "" | "status" => match kept::logins_kept_in() {
            Some(dir) => out_note(&format!("The browser keeps your logins in {}, which only you can read · /browser forget deletes them · /browser private keeps none", meccha_sys::path::shown(dir)), color),
            None => out_note("The browser forgets your logins when it closes · /browser keep to keep them", color),
        },
        "private" => {
            crate::tools::browser::close().await;
            kept::keep_logins_in(None);
            out_ok_hint("Private browser for this session", "\"browser\": {\"keep_logins\": false} in config.json for always", color);
        }
        "keep" => {
            if kept::logins_kept_in().is_none() {
                crate::tools::browser::close().await;
                kept::keep_logins_in(Some(dir));
            }
            out_ok_hint("The browser keeps your logins", "/browser forget deletes them", color);
        }
        "forget" => {
            crate::tools::browser::close().await;
            match kept::forget_logins(&dir) {
                Ok(true) => out_ok_hint("Deleted every login, cookie and site data the browser kept", "sites ask you to log in again", color),
                Ok(false) => out_note("The browser has kept no logins", color),
                Err(why) => out_err_hint("The browser's logins were not deleted", &why, color),
            }
        }
        _ => out_usage(&subcommand_usage("/browser", SUBCOMMANDS), color),
    }
    Ok(())
}
