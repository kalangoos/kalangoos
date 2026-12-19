//! What apt and dpkg write about packages: paragraphs of `Field: value`, the format of `apt-cache show` and of
//! /var/lib/dpkg/status. The only reader of it here: a field may go on for several lines, its name comes in any case, and a
//! reader that sees less than dpkg does hides from the person what an installation takes away.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Paragraph {
    /// the name in lower case, and the lines as they were written
    fields: Vec<(String, String)>,
}

/// One package another one mentions (`name:arch (>= version)`).
#[derive(Clone, Debug, PartialEq)]
pub struct Relation {
    pub name: String,
    /// None also when it cannot be read: a relation to any version says more than one left out
    pub version: Option<(String, String)>,
}

pub fn paragraphs(text: &str) -> Vec<Paragraph> {
    let mut all = Vec::new();
    let mut now = Paragraph::default();
    for line in text.split('\n').map(|l| l.trim_end_matches('\r')) {
        if line.is_empty() {
            all.push(std::mem::take(&mut now));
        } else if line.starts_with('#') {
            continue;
        } else if let Some((name, _)) = line.split_once(':').filter(|(n, _)| !n.starts_with([' ', '\t']) && !n.trim_end().contains([' ', '\t'])) {
            now.fields.push((name.trim_end().to_ascii_lowercase(), line.to_string()));
        } else if let Some((_, written)) = now.fields.last_mut() {
            // (a line of spaces too: for apt it does not end the paragraph)
            written.push('\n');
            written.push_str(line);
        }
    }
    all.push(now);
    all.retain(|p| !p.fields.is_empty());
    all
}

impl Paragraph {
    fn values<'a>(&'a self, name: &'a str) -> impl DoubleEndedIterator<Item = String> + 'a {
        self.fields.iter().filter(move |(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, written)| {
            written.split_once(':').map_or("", |(_, v)| v).split_whitespace().collect::<Vec<_>>().join(" ")
        })
    }

    /// The value in one line; empty when there is none. (Written twice, which dpkg refuses, the last one.)
    pub fn get(&self, name: &str) -> String {
        self.values(name).next_back().unwrap_or_default()
    }

    /// The packages a field mentions, in every place it is written.
    pub fn relations(&self, name: &str) -> Vec<Relation> {
        self.values(name).flat_map(|v| v.split([',', '|']).filter_map(relation).collect::<Vec<_>>()).collect()
    }

    /// The paragraph as it was written, with `name` being `value`, right after the first field.
    pub fn with(&self, name: &str, value: &str) -> String {
        let mut out: Vec<String> = self.fields.iter().filter(|(n, _)| !n.eq_ignore_ascii_case(name)).map(|(_, written)| written.clone()).collect();
        out.insert(out.len().min(1), format!("{name}: {value}"));
        out.join("\n")
    }

    pub fn written(&self) -> String {
        self.fields.iter().map(|(_, written)| written.as_str()).collect::<Vec<_>>().join("\n")
    }
}

fn relation(text: &str) -> Option<Relation> {
    let text = text.trim();
    let name = text.split(|c: char| c.is_whitespace() || "(:[<".contains(c)).next().unwrap_or("").to_ascii_lowercase();
    let version = text.split_once('(').and_then(|(_, v)| {
        let v = v.split(')').next().unwrap_or(v).trim();
        let than = v.trim_start_matches(['<', '>', '=']);
        let op = &v[..v.len() - than.len()];
        let than = than.trim();
        (["<<", "<=", "=", ">=", ">>", "<", ">"].contains(&op) && !than.is_empty()).then(|| (op.to_string(), than.to_string()))
    });
    (!name.is_empty()).then_some(Relation { name, version })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relations(text: &str, field: &str) -> Vec<String> {
        paragraphs(text)[0].relations(field).into_iter().map(|r| r.version.map_or(r.name.clone(), |(op, v)| format!("{} {op} {v}", r.name))).collect()
    }

    #[test]
    fn a_field_goes_on_for_several_lines() {
        for field in ["Replaces", "Breaks", "Conflicts", "Provides", "Depends"] {
            let want = ["a", "b << 2", "c", "d >= 1:3~rc1"];
            for text in [
                format!("Package: x\n{field}: a, b (<< 2), c, d (>= 1:3~rc1)\nVersion: 1\n"),
                format!("Package: x\n{field}: a,\n b (<< 2),\n c,\n d (>= 1:3~rc1)\nVersion: 1\n"),
                format!("Package: x\n{field}:\n a\n , b (<<\n 2)\n\t, c:any, d:amd64 (>=1:3~rc1) [amd64] <!nocheck>\nVersion: 1\n"),
                format!("Package: x\r\n{field}: a,\r\n b (<< 2),\r\n c, d (>= 1:3~rc1)\r\nVersion: 1\r\n"),
                format!("Package: x\n{}: a,\n# nothing here\n b (<< 2),\n \n c | d (>= 1:3~rc1)\nVersion: 1\n", field.to_uppercase()),
                format!("Package: x\nVersion: 1\n{} : a,\n b (<< 2), c, d (>= 1:3~rc1)", field.to_lowercase()),
                format!("Package: x\n{field}: a, b (<< 2)\nVersion: 1\n{field}: c,\n d (>= 1:3~rc1)"),
            ] {
                assert_eq!(relations(&text, field), want, "{text:?}");
                assert_eq!(paragraphs(&text)[0].get("Version"), "1", "{text:?}");
            }
        }
        assert_eq!(relations("Replaces: a (nonsense), b (=> 1), c ()", "Replaces"), ["a", "b", "c"], "any version, when it cannot be read");
        assert!(relations("Replaces:\nPackage: x", "Replaces").is_empty());
    }

    #[test]
    fn a_paragraph_is_kept_as_it_was_written() {
        let text = "Package: x\nstatus: deinstall ok\n config-files\nConffiles:\n /etc/x 0123\n /etc/y 4567 obsolete\nDescription: one\n .\n Status: not a field\n\n\nPackage: y\nVersion: 2\n";
        let p = paragraphs(text);
        assert_eq!((p.len(), p[0].get("Status"), p[1].get("Package")), (2, "deinstall ok config-files".into(), "y".into()));
        assert_eq!(p[0].get("Conffiles"), "/etc/x 0123 /etc/y 4567 obsolete");
        assert_eq!(p[0].with("Status", "install ok installed"),
            "Package: x\nStatus: install ok installed\nConffiles:\n /etc/x 0123\n /etc/y 4567 obsolete\nDescription: one\n .\n Status: not a field");
        assert_eq!(p[1].written(), "Package: y\nVersion: 2");
        assert!(paragraphs("\n\r\n\n").is_empty());
    }
}
