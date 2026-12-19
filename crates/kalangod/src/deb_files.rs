//! The files a package brings, read from the package itself, and whose they already are. Names are bytes from end to end: what
//! dpkg prints for a person (`dpkg-deb -c`) writes an accent as `\303\251`, and dpkg's own lists have the byte. What this
//! cannot read whole is an error, never a file less: whoever asks takes an error as "no".

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;

type Name = Vec<u8>;

/// The files (not the folders) in the tar of a package (`dpkg-deb --fsys-tarfile`). There is more than one way to read a
/// strange tar, and dpkg's is its own: only the form `dpkg-deb` writes is taken, where every reader sees the same files.
/// Anything else is refused, or a package made for it could write a file that is not in this list.
pub fn in_tar(mut tar: impl Read) -> Result<Vec<Name>, String> {
    let (mut found, mut seen) = (Vec::new(), BTreeSet::new());
    // (GNU's long names: of the next entry, and of where its link leads)
    let (mut long, mut long_link): (Option<Name>, Option<Name>) = (None, None);
    loop {
        let mut h = [0u8; 512];
        tar.read_exact(&mut h).map_err(|e| format!("tar: {e}"))?;
        if h.iter().all(|b| *b == 0) {
            if long.is_some() || long_link.is_some() {
                return Err("tar: a name of nothing".into());
            }
            return only_zeros(&mut tar).map(|()| found);
        }
        let sum: u64 = h.iter().enumerate().map(|(i, b)| if (148..156).contains(&i) { 32 } else { u64::from(*b) }).sum();
        if number(&h[148..156]) != Some(sum) {
            return Err("tar: checksum".into());
        }
        let gnu = match &h[257..265] {
            b"ustar  \0" => true,
            b"ustar\x0000" => false,
            _ => return Err("tar: format".into()),
        };
        let size = number(&h[124..136]).ok_or("tar: size")?;
        let kind = h[156];
        if gnu && matches!(kind, b'L' | b'K') {
            let name = long_name(&mut tar, size)?;
            let of = if kind == b'L' { &mut long } else { &mut long_link };
            if of.replace(name).is_some() {
                return Err("tar: two names".into());
            }
            continue;
        }
        if !matches!(kind, b'0'..=b'6') || kind != b'0' && size != 0 {
            return Err(format!("tar: kind {kind}, size {size}"));
        }
        let short = text(&h[..100]).ok_or("tar: name")?;
        let prefix = text(&h[345..500]).ok_or("tar: name")?;
        let name = match long.take() {
            Some(long) if prefix.is_empty() && !short.is_empty() && long.starts_with(short) => long,
            Some(_) => return Err("tar: two names".into()),
            None if prefix.is_empty() => short.to_vec(),
            None if !gnu => [prefix, b"/", short].concat(),
            None => return Err("tar: name".into()),
        };
        let link = text(&h[157..257]).ok_or("tar: link")?;
        if long_link.take().is_some_and(|long| link.is_empty() || !long.starts_with(link)) || link.is_empty() == matches!(kind, b'1' | b'2') {
            return Err("tar: link".into());
        }
        if kind == b'5' {
            if !matches!(&name[..], b"." | b"./" | b"/") {
                clean(name.strip_suffix(b"/").unwrap_or(&name))?;
            }
            continue;
        }
        let name = clean(&name)?;
        if !seen.insert(name.clone()) {
            return Err(format!("tar: twice {}", String::from_utf8_lossy(&name)));
        }
        found.push(name);
        skip(&mut tar, size.next_multiple_of(512))?;
    }
}

/// A text of the header: up to the first zero, with nothing but zeros after it.
fn text(field: &[u8]) -> Option<&[u8]> {
    let end = field.iter().position(|b| *b == 0).unwrap_or(field.len());
    field[end..].iter().all(|b| *b == 0).then_some(&field[..end])
}

fn long_name(tar: &mut impl Read, size: u64) -> Result<Name, String> {
    if !(2..=1 << 16).contains(&size) {
        return Err("tar: name".into());
    }
    let mut name = vec![0; size as usize];
    tar.read_exact(&mut name).map_err(|e| format!("tar: {e}"))?;
    skip(tar, size.next_multiple_of(512) - size)?;
    if name.pop() != Some(0) || name.contains(&0) {
        return Err("tar: name".into());
    }
    Ok(name)
}

/// A number of the header, in octal digits (a package has no need of a longer one).
fn number(field: &[u8]) -> Option<u64> {
    let end = field.iter().position(|b| !(b'0'..=b'7').contains(b)).unwrap_or(field.len());
    if end == 0 || !field[end..].iter().all(|b| matches!(b, 0 | b' ')) {
        return None;
    }
    u64::from_str_radix(std::str::from_utf8(&field[..end]).ok()?, 8).ok()
}

fn only_zeros(tar: &mut impl Read) -> Result<(), String> {
    let mut piece = [0u8; 8192];
    loop {
        match tar.read(&mut piece) {
            Ok(0) => return Ok(()),
            Ok(n) if piece[..n].iter().all(|b| *b == 0) => {}
            Ok(_) => return Err("tar: something after the end".into()),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(format!("tar: {e}")),
        }
    }
}

fn skip(tar: &mut impl Read, n: u64) -> Result<(), String> {
    let done = std::io::copy(&mut tar.take(n), &mut std::io::sink()).map_err(|e| format!("tar: {e}"))?;
    if done == n { Ok(()) } else { Err("tar: cut short".into()) }
}

/// The name as dpkg's lists have it, from the root: `./usr/x`, `/usr/x` or `usr/x`, with no empty, `.` or `..` part.
fn clean(name: &[u8]) -> Result<Name, String> {
    let rest = name.strip_prefix(b"./").or_else(|| name.strip_prefix(b"/")).unwrap_or(name);
    if rest.contains(&b'\n') || rest.split(|b| *b == b'/').any(|p| matches!(p, b"" | b"." | b"..")) {
        return Err(format!("tar: {}", String::from_utf8_lossy(name)));
    }
    Ok(one_place([b"/", rest].concat()))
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

    /// An entry as GNU tar writes it, then changed by `change` before its checksum.
    fn made(name: &[u8], kind: u8, size: usize, contents: &[u8], change: impl Fn(&mut [u8; 512])) -> Vec<u8> {
        let mut h = [0u8; 512];
        h[..name.len().min(100)].copy_from_slice(&name[..name.len().min(100)]);
        h[124..135].copy_from_slice(format!("{size:011o}").as_bytes());
        h[156] = kind;
        if matches!(kind, b'1' | b'2') {
            h[157..163].copy_from_slice(b"target");
        }
        h[257..265].copy_from_slice(b"ustar  \0");
        change(&mut h);
        h[148..156].fill(b' ');
        let sum: u64 = h.iter().map(|b| u64::from(*b)).sum();
        h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
        let mut out = h.to_vec();
        out.extend(contents);
        out.resize(out.len().next_multiple_of(512), 0);
        out
    }

    fn entry(name: &[u8], kind: u8, contents: &[u8]) -> Vec<u8> {
        made(name, kind, contents.len(), contents, |_| ())
    }

    fn end() -> Vec<u8> {
        vec![0; 1024]
    }

    #[test]
    fn names_are_the_bytes_that_are_there() {
        let long = [b"./usr/share/".as_slice(), &[b'x'; 120]].concat();
        let tar = [
            entry(b"./", b'5', b""), entry(b"./usr/bin/", b'5', b""), entry(b"./usr/bin/caf\xc3\xa9", b'0', &[1; 700]), entry(b"./usr/bin/\xff -> a", b'0', b""),
            entry(b"./lib/x.so", b'2', b""), entry(b"/usr/bin/a link to b", b'1', b""),
            entry(b"././@LongLink", b'L', &[&long[..], b"\0"].concat()), entry(&long, b'0', b"12"),
            entry(b"././@LongLink", b'K', b"target/of/the/link\0"), entry(b"./usr/l", b'2', b""),
            made(b"file", b'0', 0, b"", |h| { h[257..265].copy_from_slice(b"ustar\x0000"); h[345..352].copy_from_slice(b"usr/sub"); }), end(),
        ].concat();
        let want: Vec<Name> = vec![b"/usr/bin/caf\xc3\xa9".to_vec(), b"/usr/bin/\xff -> a".to_vec(), b"/usr/lib/x.so".to_vec(), b"/usr/bin/a link to b".to_vec(),
            long[1..].to_vec(), b"/usr/l".to_vec(), b"/usr/sub/file".to_vec()];
        assert_eq!(in_tar(&tar[..]).unwrap(), want);
    }

    #[test]
    fn a_tar_that_can_be_read_another_way_is_refused() {
        let ok = entry(b"./a", b'0', b"1");
        let hidden = entry(b"./hidden", b'0', b"");
        let long = |kind: u8, name: &[u8]| entry(b"././@LongLink", kind, name);
        let mut sum = ok.clone();
        sum[0] = b'x';
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("checksum", sum),
            ("a file with the name of a folder", entry(b"./a/", b'0', &hidden)),
            ("the old kind of a file", made(b"./a", 0, 0, b"", |_| ())),
            ("the old kind, with the name of a folder", made(b"./a/", 0, 512, &hidden, |_| ())),
            ("a folder with contents", entry(b"./a/", b'5', &hidden)),
            ("a link with contents", entry(b"./a", b'2', &hidden)),
            ("a hard link with contents", entry(b"./a", b'1', &hidden)),
            ("a link to nothing", made(b"./a", b'2', 0, b"", |h| h[157..163].fill(0))),
            ("a file with a link", made(b"./a", b'0', 0, b"", |h| h[157] = b'x')),
            ("contiguous", entry(b"./a", b'7', b"")),
            ("pax", entry(b"./a", b'x', b"")),
            ("pax for all", entry(b"./a", b'g', b"")),
            ("sparse", entry(b"./a", b'S', b"")),
            ("no format", made(b"./a", b'0', 0, b"", |h| h[257..265].fill(0))),
            ("a prefix in the GNU format", made(b"./a", b'0', 0, b"", |h| h[345] = b'x')),
            ("something after the name", made(b"./a", b'0', 0, b"", |h| h[50] = b'x')),
            ("a binary size", made(b"./a", b'0', 0, b"", |h| h[124] = 0x80)),
            ("a negative size", made(b"./a", b'0', 0, b"", |h| h[124] = b'-')),
            ("two numbers in the size", made(b"./a", b'0', 0, b"", |h| h[126] = b' ')),
            ("no size", made(b"./a", b'0', 0, b"", |h| h[124..136].fill(0))),
            ("two long names", [long(b'L', b"./a1\0"), long(b'L', b"./a2\0"), ok.clone()].concat()),
            ("a long name that is not the entry's", [long(b'L', b"./other\0"), ok.clone()].concat()),
            ("a long name in two", [long(b'L', b"./a\0/b\0"), ok.clone()].concat()),
            ("a long name with no end", [long(b'L', b"./ab"), ok.clone()].concat()),
            ("an empty long name", [long(b'L', b""), ok.clone()].concat()),
            ("a long link for a file", [long(b'K', b"./a\0"), ok.clone()].concat()),
            ("a long name of nothing", long(b'L', b"./a\0")),
            ("the same file twice", [ok.clone(), ok.clone()].concat()),
            ("the same file twice, by two names", [entry(b"./lib/a", b'0', b""), entry(b"./usr/lib/a", b'0', b"")].concat()),
            ("up", entry(b"./../etc/x", b'0', b"")), ("up, in a folder", entry(b"./a/../../b/", b'5', b"")),
            ("two bars", entry(b"./a//b", b'0', b"")), ("a dot", entry(b"./a/./b", b'0', b"")), ("two dots of start", entry(b"././b", b'0', b"")),
            ("a line", entry(b"./a\nb", b'0', b"")), ("no name", entry(b"", b'0', b"")), ("the root as a file", entry(b"./", b'0', b"")),
        ];
        for (what, tar) in cases {
            assert!(in_tar(&[tar, end()].concat()[..]).is_err(), "{what}");
        }
        assert!(in_tar(&[ok.clone(), end(), hidden.clone(), end()].concat()[..]).is_err(), "after the end");
        assert!(in_tar(&[ok.clone(), vec![0; 512], hidden].concat()[..]).is_err(), "after one block of the end");
        assert!(in_tar(&ok[..]).is_err() && in_tar(&ok[..600]).is_err() && in_tar(&b""[..]).is_err(), "cut short");
        assert_eq!(in_tar(&[ok, end()].concat()[..]).unwrap(), [b"/a".to_vec()]);
    }

    /// For `vm/tar-do-dpkg.py`, that compares it with what the real dpkg writes: beside each package of the
    /// current folder, its list (`.files`), or why it was refused (`.refused`).
    #[test]
    #[ignore]
    fn lists_the_packages_of_a_folder() {
        for e in std::fs::read_dir(".").unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_none_or(|x| x != "deb") {
                continue;
            }
            match crate::apt::files_of(&p) {
                Ok(files) => std::fs::write(p.with_extension("files"), files.join(&b'\n')),
                Err(e) => std::fs::write(p.with_extension("refused"), e),
            }
            .unwrap();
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
