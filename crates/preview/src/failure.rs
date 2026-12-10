//! Why a page did not load, as the tab says it: upstream's
//! `PREVIEW_ERROR_CODE_MESSAGES` (`previewConstants.ts`), whose Chromium
//! codes each web view reports in its own way.

/// Why a page did not load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// Nothing listens at the address, as a dev server that stopped.
    Refused,
    /// The host's name did not resolve.
    HostNotFound,
    TimedOut,
    /// This Mac is offline.
    Offline,
    /// The connection was reset or closed before the page came.
    ConnectionLost,
    /// The site's certificate is not trusted, expired or for another name.
    Certificate,
    TooManyRedirects,
    /// The file is gone, or tern may not read it.
    FileMissing,
    /// The page's process stopped, as when it ran out of memory.
    Crashed,
    /// Anything else, with the web view's own words.
    Other(String),
}

impl Failure {
    /// What WebKit's `NSURLErrorDomain` code means, with its description
    /// for a code tern does not name. A cancelled load (`-999`), as when
    /// another starts, is no failure.
    pub fn from_url_error(code: i64, description: &str) -> Option<Self> {
        Some(match code {
            -999 => return None,
            -1004 => Failure::Refused,
            -1003 | -1006 => Failure::HostNotFound,
            -1001 => Failure::TimedOut,
            -1009 | -1018 | -1020 => Failure::Offline,
            -1005 | -1011 => Failure::ConnectionLost,
            -1206..=-1200 => Failure::Certificate,
            -1007 => Failure::TooManyRedirects,
            -1100 | -1102 => Failure::FileMissing,
            _ => Failure::Other(description.to_owned()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_load_is_no_failure() {
        assert_eq!(Failure::from_url_error(-999, "cancelled"), None);
    }

    #[test]
    fn a_stopped_dev_server_reads_as_refused() {
        assert_eq!(Failure::from_url_error(-1004, "x"), Some(Failure::Refused));
        assert_eq!(
            Failure::from_url_error(-42, "Odd"),
            Some(Failure::Other("Odd".into()))
        );
    }
}
