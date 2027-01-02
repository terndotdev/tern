//! Tokens OpenSSL signed once with keys made for this test, in `fixtures/id-tokens.json`.

use super::*;

const TOKENS: &str = include_str!("../fixtures/id-tokens.json");

fn check(token: &str, keys: &Value) -> Result<Claims, Rejected> {
    verify(token, keys, "https://issuer.test", "client", 1_900_000_000.)
}

/// `token` with another letter in the middle of its `part`.
fn changed(token: &str, part: usize) -> String {
    let mut parts: Vec<String> = token.split('.').map(str::to_owned).collect();
    let middle = parts[part].len() / 2;
    let other = if &parts[part][middle..=middle] == "A" {
        "B"
    } else {
        "A"
    };
    parts[part].replace_range(middle..=middle, other);
    parts.join(".")
}

#[test]
fn a_token_of_either_kind_passes_until_a_byte_of_it_changes() {
    let fixture: Value = serde_json::from_str(TOKENS).unwrap();
    for kind in ["rs256", "es256"] {
        let token = fixture[kind].as_str().unwrap();
        let claims = check(token, &fixture["keys"]).unwrap();
        assert_eq!(claims.subject, "user", "{kind}");
        for part in [1, 2] {
            let refused = check(&changed(token, part), &fixture["keys"]);
            assert_eq!(refused, Err(Rejected::Invalid), "{kind}, part {part}");
        }
    }
}

#[test]
fn a_token_another_key_signed_is_refused() {
    let fixture: Value = serde_json::from_str(TOKENS).unwrap();
    let mut keys = fixture["keys"].clone();
    let (rsa, ec) = (
        changed(keys["keys"][0]["n"].as_str().unwrap(), 0),
        changed(keys["keys"][1]["x"].as_str().unwrap(), 0),
    );
    keys["keys"][0]["n"] = rsa.into();
    keys["keys"][1]["x"] = ec.into();
    for kind in ["rs256", "es256"] {
        let refused = check(fixture[kind].as_str().unwrap(), &keys);
        assert_eq!(refused, Err(Rejected::Invalid), "{kind}");
    }
}
