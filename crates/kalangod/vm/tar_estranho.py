"""Pacotes .deb feitos à mão, com um tar que dois leitores podem ler de dois jeitos. Cada um tenta esconder `escondido`."""
import io, tarfile


def entrada(nome, tipo=b"0", dentro=b"", tamanho=None, magia=b"ustar  \0", link=b"", soma=0):
    h = bytearray(512)
    h[:len(nome[:100])] = nome[:100]
    h[100:108] = b"0000755\0" if tipo == b"5" else b"0000644\0"
    h[108:116] = h[116:124] = b"0000000\0"
    h[124:136] = b"%011o\0" % (len(dentro) if tamanho is None else tamanho)
    h[136:148] = b"%011o\0" % 1700000000
    h[148:156] = b" " * 8
    h[156:157] = tipo
    h[157:157 + len(link)] = link
    h[257:265] = magia
    h[265:269] = h[297:301] = b"root"
    h[148:156] = b"%06o\0 " % (sum(h) + soma)
    return bytes(h) + dentro + bytes(-len(dentro) % 512)


def deb(controle, dados):
    """Um .deb (ar) com este DEBIAN/control e este data.tar."""
    c = io.BytesIO()
    with tarfile.open(fileobj=c, mode="w", format=tarfile.GNU_FORMAT) as t:
        i = tarfile.TarInfo("./control"); i.size = len(controle); t.addfile(i, io.BytesIO(controle))
    fora = b"!<arch>\n"
    for nome, x in ((b"debian-binary", b"2.0\n"), (b"control.tar", c.getvalue()), (b"data.tar", dados)):
        fora += b"%-16s%-12d%-6d%-6d%-8s%-10d`\n" % (nome, 0, 0, 0, b"100644", len(x)) + x + b"\n" * (len(x) % 2)
    return fora


def casos(escondido):
    """nome do caso -> data.tar. `escondido`: o caminho do arquivo que não aparece para um leitor (./usr/…)."""
    fim = bytes(1024)
    pasta = b"".join(entrada(b"./" + b"/".join(escondido.split(b"/")[1:n]) + b"/", b"5") for n in range(2, len(escondido.split(b"/"))))
    e = entrada(escondido, b"0", b"escondido\n")
    a = entrada(b"./usr/share/vm-a", b"0", b"a\n")
    pax = b"%d path=%s\n" % (len(escondido) + 9, escondido)
    return {
        "barra": pasta + entrada(b"./usr/share/vm-x/", b"0", e) + fim,
        "barra-antiga": pasta + entrada(b"./usr/share/vm-x/", b"\0", e) + fim,
        "pasta-com-dados": pasta + entrada(b"./usr/share/vm-x/", b"5", e) + fim,
        "link-com-dados": pasta + entrada(b"./usr/share/vm-x", b"2", e, link=b"vm-a") + fim,
        "duro-com-dados": pasta + a + entrada(b"./usr/share/vm-x", b"1", e, link=b"./usr/share/vm-a") + fim,
        "dois-nomes": pasta + entrada(b"././@LongLink", b"L", escondido + b"\0") + entrada(b"././@LongLink", b"L", b"./usr/share/vm-b\0") + a + fim,
        "nome-trocado": pasta + entrada(b"././@LongLink", b"L", escondido + b"\0") + a + fim,
        "pax": pasta + entrada(b"./pax", b"x", pax, magia=b"ustar\x0000") + entrada(b"./usr/share/vm-a", b"0", b"a\n", magia=b"ustar\x0000") + fim,
        "depois-do-fim": pasta + a + fim + e + fim,
        "depois-de-um-bloco": pasta + a + bytes(512) + e + fim,
        "soma-errada": pasta + a + entrada(escondido, b"0", b"escondido\n", soma=1) + fim,
        "tipo-desconhecido": pasta + entrada(b"./usr/share/vm-x", b"Z", e) + fim,
        "contiguo": pasta + entrada(b"./usr/share/vm-x", b"7", e) + fim,
        "sem-formato": pasta + entrada(escondido, b"0", b"escondido\n", magia=bytes(8)) + fim,
        "duas-barras": pasta + entrada(escondido.replace(b"share/", b"share//"), b"0", b"escondido\n") + fim,
        "duas-vezes": pasta + entrada(escondido, b"0", b"um\n") + e + fim,
        # (este é como o dpkg-deb escreve: o único que se lê)
        "normal": pasta + a + e + fim,
    }
