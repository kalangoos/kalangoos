//! What apt will do, on the approval screen and in `kalangod pendentes` (kalangod's `apt.rs` asks apt itself).

use crate::{n_, safe_text, trf, tr};
use serde_json::Value;

/// What a restore point leaves as it is, on the approval and in the result. (What the lists do not have, a repository may still
/// have: they are only what this computer fetched last.)
pub const NOT_IN_THE_LISTS: &str = n_("these stay as they are now, because the package lists on this computer do not have their earlier version: {list}. Fetching the lists again may bring it; if a repository comes back with /etc, fetch them after going back");

/// The lines of a packages card; None for any other card.
pub fn package_changes(card: &Value) -> Option<String> {
    if card["tipo"] != "pacotes" {
        return None;
    }
    let list = |k: &str| card.pointer(k).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(safe_text).collect::<Vec<_>>();
    let mut lines = Vec::new();
    // (what is removed first: it is what the person must not miss)
    for (k, text) in [
        ("/remove", n_("packages that will be removed: {list}")),
        ("/substitui", n_("installed packages that may disappear, because a new one takes their place: {list}")),
        ("/toma", n_("it takes files of these installed packages, which may disappear: {list}")),
        ("/ilegivel", n_("the files of these packages could not be read, and may be those of other installed packages: {list}")),
        ("/ficam", NOT_IN_THE_LISTS),
        ("/de_fora", n_("from a repository that is not Ubuntu's: {list}")),
        ("/instala", n_("packages that will be installed: {list}")),
        ("/muda", n_("packages that change version: {list}")),
        ("/termina", n_("packages whose interrupted installation will be finished: {list}")),
        ("/etc/apaga", n_("files that will be deleted: {list}")),
        ("/etc/troca", n_("files that will go back to what they were: {list}")),
        ("/etc/recria", n_("files that will be created again: {list}")),
    ] {
        let l = list(k);
        if !l.is_empty() {
            lines.push(trf(text, &[("list", l.join(", "))]));
        }
    }
    lines.extend(list("/erros").into_iter().map(|e| trf("apt refuses: {error}", &[("error", e)])));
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
        let t = package_changes(&json!({"tipo": "pacotes", "instala": ["new 2"], "substitui": ["old 1 (new)"], "de_fora": ["new (example.invalid)"], "termina": ["half 1"],
            "etc": {"apaga": ["/etc/a"], "troca": ["/etc/b\nc"], "recria": ["/etc/d"]}})).unwrap();
        let l: Vec<&str> = t.lines().collect();
        assert!(l.len() == 7 && l[0].contains("old 1 (new)") && l[1].contains("example.invalid") && l[3].contains("half 1") && l[4].contains("/etc/a") && l[5].contains("/etc/b") && l[6].contains("/etc/d"), "{t}");
        let t = package_changes(&json!({"tipo": "pacotes", "ficam": ["x:all=1"], "ilegivel": ["y"]})).unwrap();
        assert!(t.lines().count() == 2 && t.contains("x:all=1") && t.contains('y'), "{t}");
        assert_eq!(package_changes(&json!({"tipo": "pacotes", "erros": ["a\nb"]})).unwrap().lines().count(), 1, "one line each");
        assert!(package_changes(&json!({"tipo": "pacotes"})).is_some() && package_changes(&json!({"tipo": "internet"})).is_none() && package_changes(&Value::Null).is_none());
    }
}
