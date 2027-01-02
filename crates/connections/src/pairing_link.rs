//! The pairing code that a link or what the user typed carries. Apart from the exchange of the
//! code, which a page in a browser does by a request of its own.

use url::Url;

/// The query or hash parameter that carries a pairing code.
const TOKEN_PARAM: &str = "token";

/// The code of a pairing link such as `https://host/pair#token=CODE`.
pub fn code_in(link: &Url) -> Option<String> {
    let from_hash = link.fragment().and_then(|fragment| {
        url::form_urlencoded::parse(fragment.as_bytes())
            .find(|(key, _)| key == TOKEN_PARAM)
            .map(|(_, value)| value.trim().to_owned())
    });
    let from_query = || {
        link.query_pairs()
            .find(|(key, _)| key == TOKEN_PARAM)
            .map(|(_, value)| value.trim().to_owned())
    };
    from_hash
        .filter(|code| !code.is_empty())
        .or_else(|| from_query().filter(|code| !code.is_empty()))
}

/// The code of what the user typed where only the server they are on can be meant: a code, or
/// a whole pairing link, with its scheme or not. `None` for nothing.
pub fn typed_code(typed: &str) -> Option<String> {
    let typed = typed.trim();
    let links = [Url::parse(typed), Url::parse(&format!("http://{typed}"))];
    let linked = links.iter().flatten().find_map(code_in);
    linked.or_else(|| Some(typed.to_owned()).filter(|code| !code.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_read_as_it_is_or_out_of_its_link() {
        for typed in [
            " ABCD-EFGH ",
            "https://box.example/pair#token=ABCD-EFGH",
            "https://box.example/pair?token=ABCD-EFGH",
            "127.0.0.1:4319/pair#token=ABCD-EFGH",
        ] {
            assert_eq!(typed_code(typed).as_deref(), Some("ABCD-EFGH"), "{typed}");
        }
        assert_eq!(typed_code("  "), None);
    }
}
