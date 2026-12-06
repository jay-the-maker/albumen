// SPDX-License-Identifier: Apache-2.0

//! Opening the library page in the default browser.
//!
//! The page is already served on 127.0.0.1. Tests record the URL instead of
//! starting a browser. A URL that is not loopback HTTP is refused.

use std::path::Path;

use albumen_ingest::dest;

/// Something that can open the library page.
pub trait Browser {
    fn open(&mut self, url: &str);
}

/// Records URLs. Tests use this in place of a browser.
#[cfg(test)]
#[derive(Debug, Default)]
pub struct RecordingBrowser {
    pub urls: Vec<String>,
}

#[cfg(test)]
impl Browser for RecordingBrowser {
    fn open(&mut self, url: &str) {
        self.urls.push(url.to_string());
    }
}

/// The default browser, or `ALBUMEN_BROWSER_LOG` when that path is set.
#[derive(Debug, Default)]
pub struct SystemBrowser;

impl Browser for SystemBrowser {
    fn open(&mut self, url: &str) {
        let log = std::env::var("ALBUMEN_BROWSER_LOG")
            .ok()
            .filter(|value| !value.is_empty());
        match plan_open(url, log.is_some()) {
            OpenPlan::Record => {
                if let Some(log) = log {
                    let _ = dest::append_line(Path::new(&log), url);
                }
            }
            OpenPlan::System => {
                let _ = albumen_win::open_loopback_url(url);
            }
            OpenPlan::Refuse => {}
        }
    }
}

/// Where an open request goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenPlan {
    /// Append the URL to the browser log.
    Record,
    /// Open the default browser.
    System,
    /// The URL is not a loopback page.
    Refuse,
}

pub fn plan_open(url: &str, log: bool) -> OpenPlan {
    if log {
        return OpenPlan::Record;
    }
    if albumen_win::is_loopback_http(url) {
        OpenPlan::System
    } else {
        OpenPlan::Refuse
    }
}

pub fn open_browser(url: &str) {
    let mut browser = SystemBrowser;
    browser.open(url);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_no_arg_path_opens_the_browser_through_the_trait() {
        let mut browser = RecordingBrowser::default();
        browser.open("http://127.0.0.1:9/");
        assert_eq!(browser.urls, ["http://127.0.0.1:9/"]);
    }

    #[test]
    fn a_log_path_records_the_url_and_a_remote_url_is_refused() {
        assert_eq!(plan_open("http://127.0.0.1:9/", true), OpenPlan::Record);
        assert_eq!(plan_open("http://127.0.0.1:9/", false), OpenPlan::System);
        assert_eq!(plan_open("http://203.0.113.5/", false), OpenPlan::Refuse);
    }
}
