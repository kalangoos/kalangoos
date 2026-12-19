//! What apt will do, on the approval screen and in `kalangod pendentes` (kalangod's `apt.rs` asks apt itself).

use crate::{n_, safe_text, trf, tr};
use serde_json::Value;

/// The lines of a packages card; None for any other card.
pub fn package_changes(card: &Value) -> Option<String> {
    if card["tipo"] != "pacotes" {
        return None;
    }
    let list = |k: &str| card[k].as_array().into_iter().flatten().filter_map(Value::as_str).map(safe_text).collect::<Vec<_>>();
    let mut lines = Vec::new();
    // (what is removed first: it is what the person must not miss)
    for (k, text) in [("remove", n_("packages that will be removed: {list}")), ("instala", n_("packages that will be installed: {list}")), ("muda", n_("packages that change version: {list}"))] {
        let l = list(k);
        if !l.is_empty() {
            lines.push(trf(text, &[("list", l.join(", "))]));
        }
    }
    lines.extend(list("erros").into_iter().map(|e| trf("apt refuses: {error}", &[("error", e)])));
    if lines.is_empty() {
        lines.push(tr("no package changes").to_string());
    }
    Some(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn everything_apt_will_do_is_said_removals_first() {
        let t = package_changes(&json!({"tipo": "pacotes", "instala": ["sl 5.02-1"], "muda": ["vim 1 → 2"], "remove": ["nano 7"], "erros": []})).unwrap();
        let l: Vec<&str> = t.lines().collect();
        assert!(l.len() == 3 && l[0].contains("nano 7") && l[1].contains("sl 5.02-1") && l[2].contains("vim 1 → 2"), "{t}");
        assert_eq!(package_changes(&json!({"tipo": "pacotes", "erros": ["a\nb"]})).unwrap().lines().count(), 1, "one line each");
        assert!(package_changes(&json!({"tipo": "pacotes"})).is_some() && package_changes(&json!({"tipo": "internet"})).is_none() && package_changes(&Value::Null).is_none());
    }
}
