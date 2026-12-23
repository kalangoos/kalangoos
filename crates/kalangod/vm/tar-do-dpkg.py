"""O que o dpkg de verdade escreve no disco é o que a nossa lista diz, ou recusamos. Como root, numa VM.
Uso: tar-do-dpkg.py PROGRAMA_DE_TESTES [PASTA_COM_DEBS]   (o PROGRAMA é o dos testes de unidade do kalangod)"""
import os, shutil, subprocess, sys, tempfile
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import tar_estranho

JUNTA = [(b"/%s/" % p, b"/usr/%s/" % p) for p in (b"bin", b"sbin", b"lib", b"lib64", b"lib32")] + [(b"/var/run/", b"/run/"), (b"/var/lock/", b"/run/lock/")]


def um_lugar(p):
    return next((n + p[len(v):] for v, n in JUNTA if p.startswith(v)), p)


def dados(deb):
    """O data.tar do pacote, aberto pelo dpkg-deb."""
    return subprocess.run(["dpkg-deb", "--fsys-tarfile", deb], capture_output=True, check=True).stdout


def main():
    d = tempfile.mkdtemp(prefix="tar-dpkg"); n = 0
    CONTROLE = b"Package: vm-x%d\nVersion: 1\nArchitecture: all\nMaintainer: t <t@example.invalid>\nDescription: t\n"
    nomes = {}
    for caso, tar in tar_estranho.casos(b"./usr/share/vm-velho/a").items():
        n += 1; open(f"{d}/{n}.deb", "wb").write(tar_estranho.deb(CONTROLE % n, tar)); nomes[n] = caso
    for p in sorted(os.listdir(sys.argv[2])) if len(sys.argv) > 2 else []:
        # (o data.tar do pacote como é, sem os scripts dele)
        n += 1; open(f"{d}/{n}.deb", "wb").write(tar_estranho.deb(CONTROLE % n, dados(f"{sys.argv[2]}/{p}"))); nomes[n] = p
    subprocess.run([sys.argv[1], "--ignored", "--exact", "deb_files::tests::lists_the_packages_of_a_folder"], cwd=d, check=True, stdout=subprocess.DEVNULL)
    ruins = iguais = recusados = 0
    for i, caso in nomes.items():
        r = f"{d}/raiz"; shutil.rmtree(r, ignore_errors=True); os.makedirs(f"{r}/var/lib/dpkg/updates"); os.makedirs(f"{r}/var/lib/dpkg/info")
        open(f"{r}/var/lib/dpkg/status", "w").close()
        s = subprocess.run(["dpkg", f"--root={r}", "--force-depends", "--force-script-chrootless", "--unpack", f"{d}/{i}.deb"], capture_output=True, text=True)
        disco = set()
        for base, pastas, arquivos in os.walk(os.fsencode(r)):
            b = base[len(os.fsencode(r)):]
            if b.startswith(b"/var/lib/dpkg"): continue
            disco |= {um_lugar(b + b"/" + a) for a in arquivos + [p for p in pastas if os.path.islink(base + b"/" + p)]}
        disco = {p.removesuffix(b".dpkg-new") for p in disco}
        feito = i <= len(tar_estranho.casos(b"./usr/x/a"))
        if os.path.exists(f"{d}/{i}.refused"):
            recusados += 1
            if feito: print(f"  recusado {caso}: {open(f'{d}/{i}.refused').read().split(': ', 1)[-1]} | o dpkg {'aceita' if s.returncode == 0 else 'recusa'}{', e escreve o escondido' if b'/usr/share/vm-velho/a' in disco else ''}")
            else: ruins += 1; print(f"  FALHOU recusado um pacote de verdade: {caso}: {open(f'{d}/{i}.refused').read()}")
            continue
        nossa = set(filter(None, open(f"{d}/{i}.files", "rb").read().split(b"\n")))
        if s.returncode or nossa != disco:
            ruins += 1; print(f"  FALHOU {caso}: dpkg {s.returncode} {s.stderr[-200:]}; só na lista {sorted(nossa - disco)[:3]}; só no disco {sorted(disco - nossa)[:3]}")
        else: iguais += 1
    shutil.rmtree(d)
    print(f"{iguais} com a lista igual ao disco, {recusados} recusados, {ruins} errados"); sys.exit(1 if ruins else 0)


main()
