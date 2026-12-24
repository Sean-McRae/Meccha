//! browser-use's `AboutBlankWatchdog` (spec Part F §3.5): the "Starting
//! agent XXXX..." DVD-screensaver overlay on `about:blank` tabs, and a new
//! `about:blank` tab when the last tab closes (so the browser never exits
//! for want of a window).
//!
//! The overlay is visible in screenshots of an `about:blank` tab, exactly
//! as with Pyris. `XXXX` is the last 4 characters of the session's id.

use super::super::net::SessionNet;
use super::super::session::BrowserInstance;
use serde_json::{json, Value};
use std::sync::Arc;

/// The overlay script, verbatim from browser-use (`{label}` is the
/// session label).
pub const DVD_SCREENSAVER_JS: &str = r#"
				(function(browser_session_label) {
					// Idempotency check
					if (window.__dvdAnimationRunning) {
						return; // Already running, don't add another
					}
					window.__dvdAnimationRunning = true;
					
					// Ensure document.body exists before proceeding
					if (!document.body) {
						// Try again after DOM is ready
						window.__dvdAnimationRunning = false; // Reset flag to retry
						if (document.readyState === 'loading') {
							document.addEventListener('DOMContentLoaded', () => arguments.callee(browser_session_label));
						}
						return;
					}
					
					const animated_title = `Starting agent ${browser_session_label}...`;
					if (document.title === animated_title) {
						return;      // already run on this tab, dont run again
					}
					document.title = animated_title;

					// Create the main overlay
					const loadingOverlay = document.createElement('div');
					loadingOverlay.id = 'pretty-loading-animation';
					loadingOverlay.style.position = 'fixed';
					loadingOverlay.style.top = '0';
					loadingOverlay.style.left = '0';
					loadingOverlay.style.width = '100vw';
					loadingOverlay.style.height = '100vh';
					loadingOverlay.style.background = '#000';
					loadingOverlay.style.zIndex = '99999';
					loadingOverlay.style.overflow = 'hidden';

					// Create the image element
					const img = document.createElement('img');
					img.src = 'https://cf.browser-use.com/logo.svg';
					img.alt = 'Browser-Use';
					img.style.width = '200px';
					img.style.height = 'auto';
					img.style.position = 'absolute';
					img.style.left = '0px';
					img.style.top = '0px';
					img.style.zIndex = '2';
					img.style.opacity = '0.8';

					loadingOverlay.appendChild(img);
					document.body.appendChild(loadingOverlay);

					// DVD screensaver bounce logic
					let x = Math.random() * (window.innerWidth - 300);
					let y = Math.random() * (window.innerHeight - 300);
					let dx = 1.2 + Math.random() * 0.4; // px per frame
					let dy = 1.2 + Math.random() * 0.4;
					// Randomize direction
					if (Math.random() > 0.5) dx = -dx;
					if (Math.random() > 0.5) dy = -dy;

					function animate() {
						const imgWidth = img.offsetWidth || 300;
						const imgHeight = img.offsetHeight || 300;
						x += dx;
						y += dy;

						if (x <= 0) {
							x = 0;
							dx = Math.abs(dx);
						} else if (x + imgWidth >= window.innerWidth) {
							x = window.innerWidth - imgWidth;
							dx = -Math.abs(dx);
						}
						if (y <= 0) {
							y = 0;
							dy = Math.abs(dy);
						} else if (y + imgHeight >= window.innerHeight) {
							y = window.innerHeight - imgHeight;
							dy = -Math.abs(dy);
						}

						img.style.left = `${x}px`;
						img.style.top = `${y}px`;

						requestAnimationFrame(animate);
					}
					animate();

					// Responsive: update bounds on resize
					window.addEventListener('resize', () => {
						x = Math.min(x, window.innerWidth - img.offsetWidth);
						y = Math.min(y, window.innerHeight - img.offsetHeight);
					});

					// Add a little CSS for smoothness
					const style = document.createElement('style');
					style.textContent = `
						#pretty-loading-animation {
							/*backdrop-filter: blur(2px) brightness(0.9);*/
						}
						#pretty-loading-animation img {
							user-select: none;
							pointer-events: none;
						}
					`;
					document.head.appendChild(style);
				})('{label}');
			"#;

/// The script for one session label.
pub fn dvd_screensaver_script(label: &str) -> String {
    DVD_SCREENSAVER_JS.replace("{label}", label)
}

/// browser-use `_cdp_get_all_pages()` (tabs whose URL is http(s), a new-tab
/// page or exactly `about:blank`).
pub fn valid_pages(instance: &BrowserInstance) -> Vec<super::super::session::TargetInfo> {
    instance
        .targets()
        .into_iter()
        .filter(|t| matches!(t.kind.as_str(), "page" | "tab"))
        .filter(|t| {
            let u = t.url.as_str();
            super::tabs::is_new_tab_page(u)
                || u == "about:blank"
                || u.starts_with("http://")
                || u.starts_with("https://")
        })
        .collect()
}

/// pyris engine: `_show_dvd_screensaver_loading_animation_cdp`.
pub async fn show_dvd_screensaver_loading_animation(
    instance: &BrowserInstance,
    target_id: &str,
    label: &str,
) {
    let Some(session) = instance.session_for_target(target_id) else {
        log::error!("browser: Error injecting DVD screensaver: no session for {target_id}");
        return;
    };
    if let Err(e) = instance
        .cdp()
        .send(
            "Runtime.evaluate",
            json!({"expression": dvd_screensaver_script(label)}),
            Some(&session),
        )
        .await
    {
        log::error!("browser: Error injecting DVD screensaver: {e}");
    }
}

/// pyris engine: `_show_dvd_screensaver_on_about_blank_tabs`.
pub async fn show_dvd_screensaver_on_about_blank_tabs(
    instance: &BrowserInstance,
    net: &SessionNet,
) {
    for t in valid_pages(instance) {
        if t.url == "about:blank" {
            show_dvd_screensaver_loading_animation(instance, &t.target_id, &net.label).await;
        }
    }
}

/// pyris engine: `AboutBlankWatchdog.on_TabClosedEvent`: with no tab left,
/// open an `about:blank` one (browser-use `NavigateToUrlEvent(new_tab=True)`:
/// a new focused tab, its `TabCreatedEvent`) and show the overlay.
pub async fn on_tab_closed(
    state: &Arc<super::super::daemon_state::DaemonState>,
    net: &Arc<SessionNet>,
) {
    if net.is_stopping() {
        return;
    }
    let Some(instance) = net.instance() else {
        return;
    };
    if !instance.is_alive() || instance.cdp().is_closed() {
        return;
    }
    if !valid_pages(&instance).is_empty() {
        return;
    }
    let created = instance
        .cdp()
        .send("Target.createTarget", json!({"url": "about:blank"}), None)
        .await;
    let target_id = match created {
        Ok(r) => r
            .get("targetId")
            .and_then(Value::as_str)
            .map(str::to_string),
        Err(e) => {
            log::error!("browser: Error ensuring about:blank tab: {e}");
            None
        }
    };
    if let Some(id) = target_id {
        if let Ok(page) = instance.page(&id).await {
            instance.set_focus(page.target_id());
        }
        super::super::net::on_tab_created(state, &id, "about:blank").await;
    }
    show_dvd_screensaver_on_about_blank_tabs(&instance, net).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_is_browser_uses() {
        let s = dvd_screensaver_script("ab12");
        assert!(s.starts_with("\n\t\t\t\t(function(browser_session_label) {\n"));
        assert!(s.contains("window.__dvdAnimationRunning = true;"));
        assert!(s.contains("const animated_title = `Starting agent ${browser_session_label}...`;"));
        assert!(s.ends_with("})('ab12');\n\t\t\t"));
    }
}
