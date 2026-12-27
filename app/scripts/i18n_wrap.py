"""Marca los textos de la interfaz para traducir.

  python scripts/i18n_wrap.py --dry      muestra qué cambiaría
  python scripts/i18n_wrap.py --apply    envuelve "texto" en tr("texto") y format!(…) en tf!(…)
  python scripts/i18n_wrap.py --keys     escribe i18n/claves.json con todos los textos a traducir

Las cadenas que son claves, nombres de archivo, comparaciones, registros (log) o patrones de
match no se tocan. Las de const/static no se pueden envolver: se listan igual en las claves y se
traducen donde se muestran.
"""
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
UI = ["ui.rs", "ui_glass.rs", "ui_panel.rs", "ui_themes.rs", "ui_plugins.rs", "ui_summary.rs", "ui_profiles.rs"]
OTHER = ["optim.rs", "alerts.rs", "engine.rs", "scene.rs"]
BRANDS = {"Kick", "Twitch", "YouTube", "TikTok", "WALD", "OBS", "AMD", "NVIDIA", "Intel", "Discord", "Spotify",
          "Streamlabs", "StreamElements", "Botrix", "Valorant", "Windows", "Xbox", "Ko-fi", "Cafecito", "H.264", "AAC",
          "Minecraft", "Vidrio", "Frutilla", "Segoe", "RNNoise", "Instagram", "Facebook", "X"}

SKIP_BEFORE = re.compile(
    r"(==|!=|\bcase)\s*$"
    r"|\b(contains|starts_with|ends_with|eq_ignore_ascii_case|strip_prefix|strip_suffix|find|rfind|split|splitn|rsplit|"
    r"split_once|rsplit_once|replace|replacen|trim_start_matches|trim_end_matches|get|id_salt|id_source|push_id|"
    r"Id::new|top|bottom|left|right|Grid::new|name|include_str!|include_bytes!|env!|concat!|join|matches!|parse|"
    r"insert|remove|entry|with_extension|set_extension|from_id_salt|new_with_id|get_mut|position|load_texture|"
    r"read_reg|reg_|tf|from_theme|import_obs_qss|Command::new|arg|args|env|var|var_os|key|hotkey|w|wide|pcwstr|HSTRING::from|h|s|w!|PCWSTR)\s*\(\s*(\w+\s*,\s*)?$"
    r"|\b(trace|debug|info|warn|error|anyhow|bail|panic|unreachable|todo|assert|assert_eq|assert_ne|debug_assert|"
    r"write|writeln|print|println|eprint|eprintln|ensure)!\s*\([^;]*$"
    r"|\.(context|expect)\(\s*$"
    r"|with_context\(\s*\|\|\s*$"
)
SKIP_LINE = re.compile(r"^\s*(#\[|//)")
FORMATLIKE = re.compile(r"\{\{|\}\}|\{[^{}]*\}")


def decode(raw):
    """Valor de una cadena de Rust (sin las comillas)."""
    out, i = [], 0
    while i < len(raw):
        c = raw[i]
        if c != "\\":
            out.append(c)
            i += 1
            continue
        n = raw[i + 1]
        if n == "n":
            out.append("\n")
            i += 2
        elif n == "t":
            out.append("\t")
            i += 2
        elif n == "r":
            out.append("\r")
            i += 2
        elif n == "0":
            out.append("\0")
            i += 2
        elif n in "\\\"'":
            out.append(n)
            i += 2
        elif n == "u":
            j = raw.index("}", i)
            out.append(chr(int(raw[i + 3:j], 16)))
            i = j + 1
        elif n == "x":
            out.append(chr(int(raw[i + 2:i + 4], 16)))
            i += 4
        elif n == "\n":
            i += 2
            while i < len(raw) and raw[i] in " \t\n":
                i += 1
        else:
            out.append(n)
            i += 2
    return "".join(out)


def lex(src):
    """Cadenas normales "…" con su posición; saltea comentarios, cadenas crudas y caracteres."""
    res, i, n = [], 0, len(src)
    while i < n:
        c = src[i]
        if src.startswith("//", i):
            i = src.find("\n", i)
            i = n if i < 0 else i
        elif src.startswith("/*", i):
            depth, i = 1, i + 2
            while i < n and depth:
                if src.startswith("/*", i):
                    depth, i = depth + 1, i + 2
                elif src.startswith("*/", i):
                    depth, i = depth - 1, i + 2
                else:
                    i += 1
        elif (c == "r" or src.startswith("br", i)) and re.match(r"b?r#*\"", src[i:i + 8]) and not (i and (src[i - 1].isalnum() or src[i - 1] == "_")):
            m = re.match(r"b?r(#*)\"", src[i:])
            close = "\"" + m.group(1)
            j = src.index(close, i + m.end())
            i = j + len(close)
        elif c == "b" and src.startswith("b\"", i) and not (i and (src[i - 1].isalnum() or src[i - 1] == "_")):
            j = i + 2
            while src[j] != "\"":
                j += 2 if src[j] == "\\" else 1
            i = j + 1
        elif c == "\"":
            j = i + 1
            while src[j] != "\"":
                j += 2 if src[j] == "\\" else 1
            res.append((i, j + 1, src[i + 1:j]))
            i = j + 1
        elif c == "'":
            m = re.match(r"'(\\u\{[0-9a-fA-F]+\}|\\x[0-9a-fA-F]{2}|\\.|[^\\'])'", src[i:])
            i += m.end() if m else 1
        else:
            i += 1
    return res


def is_text(s, ui):
    if re.match(r"^(open|close|play|setaudio|stop|status|seek) ", s) or s in ("Segoe UI",):
        return False
    plain = FORMATLIKE.sub("", s).strip()
    if not re.search(r"[^\W\d_]{2,}", plain):
        return False
    if re.fullmatch(r"[a-z0-9_.:/\\@#?=&%+\-]*", plain):
        return False
    if re.fullmatch(r"[\w.\-]+\.(exe|dll|json|ini|txt|png|jpg|mp4|flv|wav|mp3|ttf|otf|ttc|rhai|md|log|lnk)", plain, re.I):
        return False
    if plain.startswith(("http://", "https://", "rtmp", "--", "C:\\")):
        return False
    words = plain.split()
    if all(w.strip("·:().,!¡¿?«»…") in BRANDS for w in words):
        return False
    if " " in plain or re.search(r"[áéíóúñÁÉÍÓÚÑ¿¡«»…]", plain):
        return True
    # Una sola palabra: en la interfaz, si empieza con mayúscula es un rótulo («Escenas», «Grabar»).
    return ui and re.match(r"^\W*[A-ZÁÉÍÓÚÑ][a-záéíóúñ]+", plain) is not None and not re.search(r"[A-Z]{2}|[a-z][A-Z]", plain)


def const_spans(src):
    spans = []
    for m in re.finditer(r"(?m)^\s*(pub(\([^)]*\))?\s+)?(const|static)\s+[A-Z_0-9]+\s*:", src):
        i, depth = m.end(), 0
        j = i
        strings = [(s + i, e + i) for s, e, _ in lex(src[i:])]
        k = 0
        while j < len(src):
            if k < len(strings) and strings[k][0] == j:
                j = strings[k][1]
                k += 1
                continue
            while k < len(strings) and strings[k][0] < j:
                k += 1
            ch = src[j]
            if ch in "([{":
                depth += 1
            elif ch in ")]}":
                depth -= 1
            elif ch == ";" and depth == 0:
                break
            j += 1
        spans.append((m.start(), j))
    return spans


def match_paren(src, i, strings):
    """Índice del paréntesis que cierra el que está en `i`."""
    depth, j, k = 0, i, 0
    while j < len(src):
        while k < len(strings) and strings[k][1] <= j:
            k += 1
        if k < len(strings) and strings[k][0] == j:
            j = strings[k][1]
            continue
        ch = src[j]
        if src.startswith("//", j):
            j = src.find("\n", j)
            continue
        if ch in "([{":
            depth += 1
        elif ch in ")]}":
            depth -= 1
            if depth == 0:
                return j
        elif ch == "'" and re.match(r"'(\\.|[^\\'])'", src[j:j + 4]):
            j += len(re.match(r"'(\\.|[^\\'])'", src[j:j + 4]).group(0))
            continue
        j += 1
    raise ValueError("paréntesis sin cerrar")


def split_args(text, strings_offset, strings):
    """Separa los argumentos de una llamada por comas de primer nivel."""
    parts, depth, start, j, k = [], 0, 0, 0, 0
    loc = [(s - strings_offset, e - strings_offset) for s, e in strings if s >= strings_offset and e <= strings_offset + len(text)]
    while j < len(text):
        while k < len(loc) and loc[k][1] <= j:
            k += 1
        if k < len(loc) and loc[k][0] == j:
            j = loc[k][1]
            continue
        ch = text[j]
        if ch in "([{":
            depth += 1
        elif ch in ")]}":
            depth -= 1
        elif ch == "|" and depth == 0:
            pass
        elif ch == "," and depth == 0:
            parts.append(text[start:j].strip())
            start = j + 1
        j += 1
    tail = text[start:].strip()
    if tail:
        parts.append(tail)
    return parts


def convert_format(lit_raw, args):
    """format!("…{x:.1}…", a) → ("…{}…", ["format!(\"{:.1}\", x)"]) o None si no se puede."""
    named = {}
    pos = []
    for a in args:
        m = re.match(r"^([a-z_][a-z0-9_]*)\s*=\s*(?!=)(.+)$", a, re.S)
        if m:
            named[m.group(1)] = m.group(2)
        else:
            pos.append(a)
    out, new_args, nxt, i = [], [], 0, 0
    s = lit_raw
    while i < len(s):
        if s.startswith("{{", i) or s.startswith("}}", i):
            out.append(s[i:i + 2])
            i += 2
            continue
        if s[i] == "{":
            j = s.index("}", i)
            inner = s[i + 1:j]
            name, _, spec = inner.partition(":")
            if name == "":
                if nxt >= len(pos):
                    return None
                expr = pos[nxt]
                nxt += 1
            elif name.isdigit():
                if int(name) >= len(pos):
                    return None
                expr = pos[int(name)]
            else:
                expr = named.get(name, name)
            if spec:
                expr = f'format!("{{:{spec}}}", {expr})'
            new_args.append(expr)
            out.append("{}")
            i = j + 1
            continue
        out.append(s[i])
        i += 1
    return "".join(out), new_args


def process(path, ui, apply, keys, report):
    src = path.read_text(encoding="utf-8")
    strings = lex(src)
    consts = const_spans(src)
    # Las pruebas no se traducen.
    t = src.find("#[cfg(test)]")
    if t >= 0:
        consts.append((t, len(src)))
    edits = []  # (start, end, new_text)
    taken = set()
    for m in re.finditer(r"\bformat!\s*\(", src):
        if any(s <= m.start() < e for s, e in consts):
            continue
        # Un format! adentro de otro: se convierte en la pasada siguiente.
        if any(a <= m.start() < b for a, b, _ in edits):
            continue
        before = src[max(0, m.start() - 160):m.start()]
        line_start = src.rfind("\n", 0, m.start()) + 1
        open_i0 = src.index("(", m.start())
        lit0 = next((x for x in strings if x[0] > open_i0), None)
        if SKIP_LINE.match(src[line_start:m.start()]) or SKIP_BEFORE.search(before):
            if lit0:
                taken.add(lit0[0])
            continue
        open_i = src.index("(", m.start())
        close_i = match_paren(src, open_i, [(s, e) for s, e, _ in strings])
        inner = src[open_i + 1:close_i]
        first = next(((s, e, raw) for s, e, raw in strings if s > open_i), None)
        if not first or src[open_i + 1:first[0]].strip():
            continue
        lit_s, lit_e, raw = first
        if not is_text(decode(raw), ui):
            taken.add(lit_s)
            continue
        rest = src[lit_e:close_i].strip()
        args = []
        if rest.startswith(","):
            off = lit_e + src[lit_e:close_i].index(",") + 1
            args = split_args(src[off:close_i], off, [(s, e) for s, e, _ in strings])
        conv = convert_format(raw, args)
        if conv is None:
            report.append(f"{path.name}: no pude convertir {src[m.start():close_i + 1][:120]}")
            taken.add(lit_s)
            continue
        tmpl, new_args = conv
        new = "tf!(\"" + tmpl + "\"" + "".join(", " + a for a in new_args) + ")"
        edits.append((m.start(), close_i + 1, new))
        keys.add(decode(tmpl))
        taken.add(lit_s)
    for s, e, raw in strings:
        if s in taken or any(a <= s < b for a, b, _ in edits):
            continue
        val = decode(raw)
        if not is_text(val, ui):
            continue
        if t >= 0 and s >= t:
            continue
        if any(a <= s < b for a, b in consts):
            keys.add(val)
            report.append(f"{path.name}: const «{val[:60]}»")
            continue
        line_start = src.rfind("\n", 0, s) + 1
        before = src[max(0, s - 160):s]
        after = src[e:e + 200]
        if SKIP_LINE.match(src[line_start:s]) or SKIP_BEFORE.search(before):
            continue
        if re.match(r"^\s*(\|\s*\"(?:[^\"\\]|\\.)*\"\s*)*=>", after):
            continue
        if re.search(r"\btr\(\s*$", before) or re.search(r"\btf!\(\s*$", before):
            keys.add(val)
            continue
        edits.append((s, e, f"tr({src[s:e]})"))
        keys.add(val)
    if apply and edits:
        edits.sort()
        out, last = [], 0
        for a, b, t in edits:
            out.append(src[last:a])
            out.append(t)
            last = b
        out.append(src[last:])
        new = "".join(out)
        if "use crate::i18n::tr;" not in new:
            m = re.search(r"(?m)^use [^\n]*;\n", new)
            pos = m.start() if m else 0
            new = new[:pos] + "use crate::i18n::tr;\n" + new[pos:]
        path.write_text(new, encoding="utf-8", newline="")
    return edits


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stderr.reconfigure(encoding="utf-8")
    mode = sys.argv[1] if len(sys.argv) > 1 else "--dry"
    keys, report, total = set(), [], 0
    for name in UI + OTHER:
        p = ROOT / "src" / name
        edits = process(p, name in UI, mode == "--apply", keys, report)
        total += len(edits)
        # Lo que quedó anidado se convierte en otra pasada.
        while mode == "--apply" and edits:
            edits = process(p, name in UI, True, keys, report)
            total += len(edits)
        if mode == "--dry":
            src = p.read_text(encoding="utf-8")
            for a, b, t in edits:
                print(f"{name}:{src.count(chr(10), 0, a) + 1}: {t[:110]}")
    print("\n".join(report), file=sys.stderr)
    print(f"cambios: {total}  textos: {len(keys)}", file=sys.stderr)
    if mode in ("--keys", "--apply"):
        (ROOT / "i18n").mkdir(exist_ok=True)
        (ROOT / "i18n" / "claves.json").write_text(json.dumps(sorted(keys), ensure_ascii=False, indent=0), encoding="utf-8")


if __name__ == "__main__":
    main()
