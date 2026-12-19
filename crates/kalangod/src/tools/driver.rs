//! NVIDIA's own driver, from Ubuntu's packages, for a computer that has such a card. Without it the card works with the
//! kernel's open one (nouveau). It is built for our kernel on this computer, so it may not build, or not load after a
//! restart: the installation is whole or nothing, and says which; and at each start, before the login screen, a card that no
//! driver took is given to nouveau.

use super::{n_, obj, s, tr, trf, Ctx, Out, Tool};
use crate::policy::{Effect, Level};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub fn tools() -> Vec<Tool> {
    vec![
        Tool { name: "driver.nvidia_estado", description: n_("This computer's NVIDIA card: the driver in use now, NVIDIA's own driver (installed or not, built for this kernel or not) and the versions of it that Ubuntu offers for this card"),
            level: Level::Observar, effect: Effect::Leitura, reversible: false, schema: super::none, run: state },
        Tool { name: "driver.nvidia_instalar", description: n_("Installs NVIDIA's own driver from Ubuntu's packages (a large download) and builds it for this kernel; if it does not build, everything it brought is taken out again. It takes effect after a restart"),
            level: Level::Sistema, effect: Effect::Escreve, reversible: true,
            schema: || obj(json!({"serie": {"type": "string", "description": "one of `series` of driver.nvidia_estado, e.g. 620"}}), &["serie"]), run: install },
        Tool { name: "driver.nvidia_remover", description: n_("Takes out the packages that NVIDIA's driver brought, with their settings; after a restart the card works with the open driver (nouveau)"),
            level: Level::Sistema, effect: Effect::Destrutiva, reversible: false,
            schema: || obj(json!({"nomes": {"type": "array", "items": {"type": "string"}, "description": "`nomes` from the undo of the installation"}}), &["nomes"]), run: remove },
    ]
}

fn read(p: PathBuf) -> String {
    std::fs::read_to_string(p).unwrap_or_default().trim().to_string()
}

/// NVIDIA's graphics cards: the PCI device number and the driver that has it.
fn cards(sys: &Path) -> Vec<(u16, Option<String>)> {
    let mut all: Vec<PathBuf> = std::fs::read_dir(sys.join("bus/pci/devices")).into_iter().flatten().flatten().map(|e| e.path()).collect();
    all.sort();
    all.into_iter().filter(|d| read(d.join("vendor")) == "0x10de" && read(d.join("class")).starts_with("0x03")).filter_map(|d| {
        let driver = std::fs::read_link(d.join("driver")).ok().and_then(|l| Some(l.file_name()?.to_str()?.to_string()));
        Some((u16::from_str_radix(read(d.join("device")).trim_start_matches("0x"), 16).ok()?, driver))
    }).collect()
}

/// NVIDIA's module built for the kernel `release`, wherever dkms put it.
fn built(modules: &Path, release: &str) -> bool {
    let there = |d: PathBuf| std::fs::read_dir(d).into_iter().flatten().flatten().any(|e| e.file_name().to_string_lossy().starts_with("nvidia.ko"));
    let base = modules.join(release);
    there(base.join("updates/dkms")) || there(base.join("extra")) || there(base.join("kernel/drivers/video"))
}

fn release() -> String {
    read("/proc/sys/kernel/osrelease".into())
}

fn built_now() -> bool {
    built(Path::new("/usr/lib/modules"), &release())
}

fn state(_: &Ctx, _: &Value) -> Result<Out, String> {
    let cards = cards(Path::new("/sys"));
    if cards.is_empty() {
        let none = tr("this computer has no NVIDIA card");
        return Ok(Out { value: json!({"placa": false, "resumo": none}), summary: none.into(), inverse: None });
    }
    let devices: Vec<u16> = cards.iter().map(|c| c.0).collect();
    let in_use: Vec<&str> = cards.iter().map(|c| c.1.as_deref().unwrap_or("")).collect();
    let series = crate::apt::nvidia_series(&devices);
    let installed = crate::apt::nvidia_installed();
    let summary = match (in_use.contains(&"nvidia"), installed.is_empty(), built_now()) {
        (true, ..) => tr("NVIDIA's driver is in use"),
        (_, true, _) => tr("the card works with the open driver (nouveau); NVIDIA's own can be installed"),
        (_, _, true) => tr("NVIDIA's driver is installed and built; it takes effect after a restart"),
        (_, _, false) => tr("NVIDIA's driver is installed but was not built for this kernel; the card works with the open one"),
    };
    Ok(Out { value: json!({"placa": true, "em_uso": in_use, "instalado": installed, "compilado": built_now(), "series": series, "resumo": summary}), summary: summary.into(), inverse: None })
}

fn install(c: &Ctx, a: &Value) -> Result<Out, String> {
    let series = s(a, "serie")?;
    let r = crate::apt::run_tool(c, "driver.nvidia_instalar", a)?;
    let arrived = r.arrived();
    let mut value = json!({"serie": series, "pacotes": arrived});
    if c.cfg.dry_run {
        return Ok(Out { value, summary: trf("NVIDIA driver {series}", &[("series", series.into())]), inverse: None });
    }
    r.tell(&mut value);
    let why = match (&r.error, built_now()) {
        (None, true) => {
            let inverse = (!arrived.is_empty()).then(|| json!({"ferramenta": "driver.nvidia_remover", "argumentos": {"nomes": arrived}}));
            value["reiniciar"] = json!(true);
            return Ok(Out { value, summary: trf("NVIDIA driver {series} installed and built; it takes effect after a restart", &[("series", series.into())]), inverse: if r.vanished.is_empty() { inverse } else { r.back() } });
        }
        (Some(e), _) => e.clone(),
        (None, false) => trf("it was not built for this kernel ({kernel})", &[("kernel", release())]),
    };
    // whole or nothing: half of it would stop every later change of packages, and keep nouveau away at the next start
    let undone = match r.changed_or_gone() {
        true => Err(tr("other packages changed too").to_string()),
        false => crate::apt::take_out(&arrived, &c.cfg.state_dir),
    };
    match undone {
        Ok(()) => {
            value["falhou"] = json!(trf("NVIDIA's driver was not installed: {why}. What it had brought was taken out, and the card works with the open driver as before", &[("why", why)]));
            value["fora_do_cartao"] = Value::Null;
            Ok(Out { value, summary: tr("NVIDIA's driver was not installed").into(), inverse: None })
        }
        Err(e) => {
            value["falhou"] = json!(trf("NVIDIA's driver was not installed: {why}. Part of it stayed: {error}", &[("why", why), ("error", e)]));
            Ok(Out { value, summary: tr("NVIDIA's driver was not installed").into(), inverse: r.back() })
        }
    }
}

fn remove(c: &Ctx, a: &Value) -> Result<Out, String> {
    let r = crate::apt::run_tool(c, "driver.nvidia_remover", a)?;
    let mut value = json!({"pacotes": super::strings(a, "nomes"), "reiniciar": true});
    r.tell(&mut value);
    Ok(Out { value, summary: tr("NVIDIA's driver was taken out; after a restart the card works with the open one").into(), inverse: if r.odd() { r.back() } else { None } })
}

/// At the start, before the login screen (kalango-placa-reserva.service): a card of NVIDIA that no driver took is given to its
/// own driver if that one is built for this kernel, and to nouveau if not, or if it does not take it. (NVIDIA's packages keep
/// nouveau from loading by itself, also when their own module is not there.)
pub fn fallback() -> i32 {
    let free = || cards(Path::new("/sys")).iter().any(|c| c.1.is_none());
    let load = |module: &str| {
        let r = super::exec("modprobe", &[module]);
        eprintln!("kalangod: placa NVIDIA: modprobe {module}: {}", r.as_ref().map_or_else(|e| e.as_str(), |_| "ok"));
    };
    if free() && built_now() {
        load("nvidia-drm");
    }
    if free() {
        load("nouveau");
    }
    i32::from(free())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_and_who_has_it() {
        let d = tempfile::tempdir().unwrap();
        let pci = d.path().join("bus/pci/devices");
        for (addr, vendor, class, device) in [("0000:00:02.0", "0x8086", "0x030000", "0x9a49"), ("0000:01:00.0", "0x10de", "0x030200", "0x28a0"), ("0000:01:00.1", "0x10de", "0x040300", "0x22be")] {
            std::fs::create_dir_all(pci.join(addr)).unwrap();
            for (f, t) in [("vendor", vendor), ("class", class), ("device", device)] {
                std::fs::write(pci.join(addr).join(f), format!("{t}\n")).unwrap();
            }
        }
        assert_eq!(cards(d.path()), [(0x28a0, None)]);
        std::os::unix::fs::symlink("../../../bus/pci/drivers/nouveau", pci.join("0000:01:00.0/driver")).unwrap();
        assert_eq!(cards(d.path()), [(0x28a0, Some("nouveau".into()))]);
    }

    #[test]
    fn a_module_of_another_kernel_is_not_built() {
        let d = tempfile::tempdir().unwrap();
        let of = |k: &str| d.path().join(k).join("updates/dkms");
        std::fs::create_dir_all(of("7.3.4-kalango")).unwrap();
        std::fs::create_dir_all(of("7.0.0-generic")).unwrap();
        std::fs::write(of("7.0.0-generic").join("nvidia.ko.zst"), "").unwrap();
        std::fs::write(of("7.3.4-kalango").join("nvidia-drm.ko.zst"), "").unwrap();
        assert!(!built(d.path(), "7.3.4-kalango") && built(d.path(), "7.0.0-generic"));
    }
}
