//! The files a package brings, read from the package itself, and whose they already are. Names are bytes from end to end: what
//! dpkg prints for a person (`dpkg-deb -c`) writes an accent as `\303\251`, and dpkg's own lists have the byte. What this
//! cannot read whole is an error, never a file less: whoever asks takes an error as "no".

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;

type Name = Vec<u8>;

/// The files (not the folders) in the tar of a package (`dpkg-deb --fsys-tarfile`), by the rules of dpkg's own reader.
pub fn in_tar(mut tar: impl Read) -> Result<Vec<Name>, String> {
    let mut found = Vec::new();
    let mut long: Option<Name> = None;
    loop {
        let mut h = [0u8; 512];
        tar.read_exact(&mut h).map_err(|e| format!("tar: {e}"))?;
        if h.iter().all(|b| *b == 0) {
            return Ok(found);
        }
        let sum: u64 = h.iter().enumerate().map(|(i, b)| if (148..156).contains(&i) { 32 } else { u64::from(*b) }).sum();
        if number(&h[148..156]) != Some(sum) {
            return Err("tar: checksum".into());
        }
        let size = number(&h[124..136]).ok_or("tar: size")?;
        let kind = h[156];
        match kind {
            // (GNU's long names: of the next entry, and of where its link leads)
            b'L' | b'K' => {
                if size > 1 << 20 {
                    return Err("tar: name".into());
                }
                let mut name = vec![0; size as usize];
                tar.read_exact(&mut name).map_err(|e| format!("tar: {e}"))?;
                skip(&mut tar, size.next_multiple_of(512) - size)?;
                if kind == b'L' {
                    long = Some(text(&name).to_vec());
                }
                continue;
            }
            b'0' | 0 | b'7' | b'1'..=b'6' => {}
            _ => return Err(format!("tar: {kind}")),
        }
        let name = long.take().unwrap_or_else(|| match &h[257..263] {
            b"ustar\0" if h[345] != 0 => [text(&h[345..500]), b"/", text(&h[..100])].concat(),
            _ => text(&h[..100]).to_vec(),
        });
        let folder = kind == b'5' || kind == 0 && name.ends_with(b"/");
        if !folder {
            found.push(clean(&name)?);
        }
        // (only a file has contents: the size of a link means nothing)
        if matches!(kind, b'0' | 0 | b'7') {
            skip(&mut tar, size.checked_next_multiple_of(512).ok_or("tar: size")?)?;
        }
    }
}

fn text(field: &[u8]) -> &[u8] {
    field.split(|b| *b == 0).next().unwrap_or(field)
}

/// A number of a tar header: octal, or binary when it is too long for that.
fn number(field: &[u8]) -> Option<u64> {
    if field[0] == 0x80 {
        return field[1..].iter().try_fold(0u64, |n, b| n.checked_mul(256)?.checked_add(u64::from(*b)));
    }
    let digits = std::str::from_utf8(text(field)).ok()?.trim();
    if digits.is_empty() { Some(0) } else { u64::from_str_radix(digits, 8).ok() }
}

fn skip(tar: &mut impl Read, n: u64) -> Result<(), String> {
    let done = std::io::copy(&mut tar.take(n), &mut std::io::sink()).map_err(|e| format!("tar: {e}"))?;
    if done == n { Ok(()) } else { Err("tar: cut short".into()) }
}

/// The name as dpkg's lists have it, from the root.
fn clean(name: &[u8]) -> Result<Name, String> {
    let parts: Vec<&[u8]> = name.split(|b| *b == b'/').filter(|p| !p.is_empty() && *p != b".").collect();
    if parts.is_empty() || parts.contains(&&b".."[..]) || name.contains(&b'\n') {
        return Err(format!("tar: {}", String::from_utf8_lossy(name)));
    }
    Ok(one_place([b"/", parts.join(&b'/').as_slice()].concat()))
}

/// The same file under one name: these folders are links to another one.
fn one_place(path: Name) -> Name {
    for (from, to) in [("/bin/", "/usr/bin/"), ("/sbin/", "/usr/sbin/"), ("/lib/", "/usr/lib/"), ("/lib64/", "/usr/lib64/"), ("/lib32/", "/usr/lib32/"),
        ("/var/run/", "/run/"), ("/var/lock/", "/run/lock/")] {
        if let Some(rest) = path.strip_prefix(from.as_bytes()) {
            return [to.as_bytes(), rest].concat();
        }
    }
    path
}

/// For each package of `new` (name, files): the installed packages that have a file of it, by dpkg's own lists. `leave_out`:
/// packages that change too (a file may go from one to the other).
pub fn taken(new: &[(String, Vec<Name>)], dpkg: &Path, leave_out: &BTreeSet<String>) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    let io = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    let mut by: BTreeMap<Name, BTreeSet<&str>> = BTreeMap::new();
    for (name, files) in new {
        for f in files {
            by.entry(f.clone()).or_default().insert(name);
        }
    }
    // (a file somebody diverted is written where the diversion leads: name, where to, whose)
    let diversions = dpkg.join("diversions");
    let all = match std::fs::read(&diversions) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => vec![],
        r => r.map_err(|e| io(&diversions, e))?,
    };
    let lines: Vec<&[u8]> = all.split(|b| *b == b'\n').collect();
    for d in lines.chunks_exact(3) {
        if let Some(who) = by.get(&one_place(d[0].to_vec())).cloned() {
            by.entry(one_place(d[1].to_vec())).or_default().extend(who.into_iter().filter(|w| w.as_bytes() != d[2]));
        }
    }
    let info = dpkg.join("info");
    let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for e in std::fs::read_dir(&info).map_err(|e| io(&info, e))? {
        let p = e.map_err(|e| io(&info, e))?.path();
        if p.extension().is_none_or(|x| x != "list") {
            continue;
        }
        let old = p.file_stem().and_then(|n| n.to_str()).ok_or_else(|| p.display().to_string())?.split(':').next().unwrap_or_default().to_string();
        if leave_out.contains(&old) || new.iter().any(|(n, _)| *n == old) {
            continue;
        }
        for line in std::fs::read(&p).map_err(|e| io(&p, e))?.split(|b| *b == b'\n') {
            for who in by.get(&one_place(line.to_vec())).into_iter().flatten() {
                found.entry(who.to_string()).or_default().insert(old.clone());
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &[u8], kind: u8, magic: &[u8; 8], contents: &[u8]) -> Vec<u8> {
        let mut h = [0u8; 512];
        h[..name.len().min(100)].copy_from_slice(&name[..name.len().min(100)]);
        h[124..135].copy_from_slice(format!("{:011o}", contents.len()).as_bytes());
        h[148..156].fill(b' ');
        h[156] = kind;
        h[257..265].copy_from_slice(magic);
        let sum: u64 = h.iter().map(|b| u64::from(*b)).sum();
        h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
        let mut out = h.to_vec();
        out.extend(contents);
        out.resize(out.len().next_multiple_of(512), 0);
        out
    }

    const GNU: &[u8; 8] = b"ustar  \0";

    #[test]
    fn names_are_the_bytes_that_are_there() {
        let long = [b"./usr/share/".as_slice(), &[b'x'; 120]].concat();
        let tar = [
            entry(b"./", b'5', GNU, b""), entry(b"./usr/bin/", b'5', GNU, b""),
            entry(b"./usr/bin/caf\xc3\xa9", b'0', GNU, &[1; 700]), entry(b"./usr/bin/\xff -> a", b'0', GNU, b""),
            entry(b"./lib/x.so", b'2', GNU, b""), entry(b"usr//bin/./a link to b", b'1', GNU, b""),
            entry(b"././@LongLink", b'L', GNU, &[&long[..], b"\0"].concat()), entry(b"cut", b'0', GNU, b"12"), vec![0; 1024],
        ].concat();
        let want: Vec<Name> = vec![b"/usr/bin/caf\xc3\xa9".to_vec(), b"/usr/bin/\xff -> a".to_vec(), b"/usr/lib/x.so".to_vec(), b"/usr/bin/a link to b".to_vec(), long[1..].to_vec()];
        assert_eq!(in_tar(&tar[..]).unwrap(), want);
    }

    #[test]
    fn what_cannot_be_read_whole_is_an_error() {
        let good = entry(b"./a", b'0', GNU, &[7; 600]);
        assert!(in_tar(&good[..]).is_err(), "no end");
        assert!(in_tar(&good[..1000]).is_err(), "cut");
        let mut bad = good.clone();
        bad[0] = b'x';
        assert!(in_tar(&[bad, vec![0; 1024]].concat()[..]).is_err(), "checksum");
        for (name, kind) in [(&b"./../etc/x"[..], b'0'), (b"./a\nb", b'0'), (b"./pax", b'x'), (b"./g", b'g')] {
            assert!(in_tar(&[entry(name, kind, GNU, b""), vec![0; 1024]].concat()[..]).is_err(), "{name:?}");
        }
    }

    #[test]
    fn a_file_of_another_package_is_known_by_its_bytes_and_through_a_diversion() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("info")).unwrap();
        for (name, files) in [("old", &b"/.\n/usr/bin\n/usr/bin/caf\xc3\xa9\n"[..]), ("libx:amd64", b"/lib/x.so\n"), ("other", b"/usr/bin\n/usr/bin/c\n"), ("new", b"/usr/b\n"), ("holder", b"/usr/bin/moved.distrib\n")] {
            std::fs::write(d.path().join("info").join(format!("{name}.list")), files).unwrap();
        }
        let new = [("new".to_string(), vec![b"/usr/bin/caf\xc3\xa9".to_vec(), b"/usr/lib/x.so".to_vec(), b"/usr/b".to_vec(), b"/usr/bin/moved".to_vec()])];
        let of = |out: &[&str]| taken(&new, d.path(), &out.iter().map(|s| s.to_string()).collect()).unwrap().remove("new").unwrap_or_default().into_iter().collect::<Vec<_>>();
        assert_eq!(of(&[]), ["libx", "old"]);
        assert_eq!(of(&["libx"]), ["old"], "both change: the file may go from one to the other");
        std::fs::write(d.path().join("diversions"), "/usr/bin/moved\n/usr/bin/moved.distrib\nsomebody\n").unwrap();
        assert_eq!(of(&["libx", "old"]), ["holder"]);
        std::fs::write(d.path().join("diversions"), "/usr/bin/moved\n/usr/bin/moved.distrib\nnew\n").unwrap();
        assert!(of(&["libx", "old"]).is_empty(), "a package's own diversion does not move its own file");
        assert!(taken(&new, &d.path().join("not-there"), &BTreeSet::new()).is_err());
    }
}
