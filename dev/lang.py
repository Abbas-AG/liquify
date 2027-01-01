#!/usr/bin/env python3
"""Keeps lang/*.po up to date with the texts in the code.

    dev/lang.py            collects the texts and updates every lang/*.po
    dev/lang.py --check    only says what's missing or gone (exit 1 if anything is)
    dev/lang.py new fr     starts a language

Texts come from ui/*.slint (@tr) and from the Rust sources: every literal there that reads like
a sentence or a label. A text with names in it is kept with {} in their places.
"""
import pathlib, re, sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
STR = r'"((?:[^"\\]|\\.)*)"'


def plain(s):
    s = re.sub(r"\\\n\s*", "", s)
    s = re.sub(r"\\u\{([0-9a-fA-F]+)\}", lambda m: chr(int(m[1], 16)), s)
    return re.sub(r"\\(.)", lambda m: {"n": "\n", "t": "\t"}.get(m[1], m[1]), s)


def quoted(s):
    return '"' + s.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n").replace("\t", "\\t") + '"'


def from_slint():
    for f in sorted((ROOT / "ui").rglob("*.slint")):
        text = re.sub(r"^\s*//.*", "", f.read_text(), flags=re.M)
        for m in re.finditer(r"@tr\(\s*" + STR + r"(?:\s*\|\s*" + STR + ")?", text):
            yield plain(m[1]).replace("{{", "{").replace("}}", "}"), plain(m[2]) if m[2] else None, f"ui/{f.relative_to(ROOT / 'ui')}"


SOURCES = ["src/ui", "src/core", "src/playback", "src/system", "src/lib.rs", "src/android.rs", "src/android_web.rs"]
SKIP = {"test_hooks.rs", "ui_tests.rs", "tests.rs", "live.rs", "lang.rs", "discord.rs", "win_trace.rs", "wide.rs", "windows_frame.rs", "logbuf.rs", "kwin.rs", "devices.rs", "migrate.rs", "interaction.rs", "window_glass.rs"}
# In src/ui nearly every literal with words is shown; elsewhere only sentences are, and these.
ALSO = {"{} followers", "{} subscribers", ", ", "{} and {}", "{}, {} {}", "Single", "Compilation", "Song", "Video", "Artists", "Episode", "Podcast", "Station", "Audiobook", "Albums", "Singles", "Title", "Flat", "Vocal", "Rock", "Acoustic", "Loudness",
        "Pop", "Jazz", "Classical", "Electronic", "Trending", "Advertisement", "Pause", "Previous", "Next", "Quit", "Untitled",
        *"Arabic Bengali Czech Danish Dutch English Finnish French German Greek Hebrew Hindi Hungarian Indonesian Italian Japanese Korean Persian Polish Portuguese Romanian Russian Spanish Swedish Thai Turkish Ukrainian Urdu Vietnamese".split()}
NEVER = re.compile(
    r"Mozilla/|GET /|StreamTitle|DBus|D-Bus|\\{2}|output =|type =|Mult|URI=|^Liquify\{|^Liquify/|Local State|Safe Storage|^OAuth|^Token \{|SAPISID|ProgramFiles|#!/|Authenticated as|CRX|googlevideo"
    r"|\(test|\btest\b|slint::|Liquify backup \{|desktop music player|VmRSS|=$|^\{\}[:/.]|\d{3,}.*\{\}|\{\}artist|kbps$| ORDER BY | LIKE |^ LIMIT|exec flatpak|SOFTWARE|youtubemusic/|\(build|rate-limited$|OpenUri"
    r"|^(create|write|read|open|collection|control|uri|read tags:|credential cache:|bad|unknown command:|no session) |^(raise|Slint's|process launcher|missing command|gl context|pixel format|refusing|settings are no|token endpoint"
    r"|no code in|something else was|left where|download state|another song plays|before the start|that's its start|no index|original mix|radio edit|clean version|sped up|from the keyring|a longer value|inside another|someone else's"
    r"|display rate|Liquify contributors|Liquify is shutting|file dialog closed|no artwork|file has no artwork|no channels|the device wants|no real device|audio key error|software mixer|PulseAudio|no download URL|unexpected Widevine"
    r"|reading the player's|the component didn't|Spotify API|Android's activity|Spotify's player host|the translation has other|half a session|recently played$|new playlist$|playlist change$|collection write)"
    r"|^\{[^}]*\}: (not listed|\{[^}]*\} ms|seek to)"
    r"|missed refreshes|: (tags|decoder) panic|at seed"
)


def reads(s, ui):
    """Whether it's something a person reads."""
    if NEVER.search(s):
        return False
    if re.sub(r"\{[^{}]*\}", "{}", s) in ALSO:
        return True
    words = re.sub(r"\{[^}]*\}", "", s)
    if not re.search(r"[A-Za-z]{2}", words) or re.search(r"https?://|^\s*(SELECT|INSERT|CREATE|UPDATE|DELETE|PRAGMA|ALTER)\b|[<>;=]{1}\w|\w/\w+/|::|^[\w.-]+$|%[0-9A-F]{2}|^--|\$\{|=>|&&", s):
        return ui and bool(re.fullmatch(r"[A-Z][a-z]+", s))
    if not ui:
        return bool(re.search(r"[A-Za-z’'…“”]+ [A-Za-z{“]", s))
    return bool(re.match(r"[A-Z“(+{·;.]", s) or re.search(r"[a-z]+ [a-z]+ ", s + " "))


TOKEN = re.compile(r'''//[^\n]*|/\*.*?\*/|\bb?r(#*)".*?"\1|b"(?:[^"\\]|\\.)*"|'(?:\\u\{[^}]*\}|\\.|[^\\'\n])'|"((?:[^"\\]|\\.)*)"''', re.S)
# Nobody reads what's in these.
UNSEEN = re.compile(r"\b(log::\w+|println|eprintln|assert\w*|debug_assert\w*|panic|unreachable|execute|execute_batch|query_row|prepare|prepare_cached|expect|cfg|env|writeln)!?\s*\(|#!?\[")


COUNTED = re.compile(STR + r",\s*" + r'"([^"]*\{n\}[^"]*)"\)')


def literals(text):
    """The strings in Rust source, without comments, raw strings, attributes, logs and queries."""
    found = [(m.start(), m.end(), m[2]) for m in TOKEN.finditer(text)]
    blank = list(text)
    for a, b, _ in found:
        blank[a:b] = " " * (b - a)
    blank = "".join(blank)
    hidden, end = [], 0
    for m in UNSEEN.finditer(blank):
        if m.start() < end:
            continue
        end, depth = m.end(), 1
        while depth and end < len(blank):
            depth += (blank[end] in "([") - (blank[end] in ")]")
            end += 1
        hidden.append((m.start(), end))
    for a, _, s in found:
        if s is not None and not any(x <= a < y for x, y in hidden):
            yield plain(s)


def from_rust():
    files = [p for s in SOURCES for p in (sorted((ROOT / s).rglob("*.rs")) if (ROOT / s).is_dir() else [ROOT / s])]
    for f in files:
        if f.name in SKIP:
            continue
        text = f.read_text()
        for m in COUNTED.finditer(text):
            yield plain(m[1]), plain(m[2]), str(f.relative_to(ROOT))
        text = COUNTED.sub("", text)
        text = re.split(r"\n#\[cfg\(test\)\]\n(?:pub(?:\(crate\))? )?mod \w+ \{", text)[0]
        for s in literals(text):
            if reads(s, "src/ui" in str(f)):
                yield re.sub(r"\{[^{}]*\}", "{}", s), None, str(f.relative_to(ROOT))


def collected():
    out = {}
    for text, plural, where in [*from_slint(), *from_rust()]:
        entry = out.setdefault(text, [plural, []])
        entry[0] = entry[0] or plural
        if where not in entry[1]:
            entry[1].append(where)
    return out


def read(path):
    """The translations in a .po file: text -> its forms."""
    out, now, at = {}, {"id": None, "str": []}, None
    for line in [*path.read_text().splitlines(), ""]:
        line = line.strip()
        m = re.match(r"(msgid_plural|msgid|msgstr)(?:\[\d+\])?\s*" + STR, line)
        if m:
            at = m[1]
            if at == "msgid":
                now["id"] = plain(m[2])
            elif at == "msgstr":
                now["str"].append(plain(m[2]))
        elif line.startswith('"') and at:
            s = plain(line[1:-1])
            if at == "msgid":
                now["id"] += s
            elif at == "msgstr":
                now["str"][-1] += s
        elif not line and now["id"] is not None:
            out[now["id"]] = now["str"]
            now, at = {"id": None, "str": []}, None
    return out


FORMS = {"ar": 6, "ru": 3, "uk": 3, "pl": 3, "cs": 3, "ja": 1, "zh": 1, "ko": 1, "vi": 1, "th": 1, "id": 1, "he": 3}


def write(path, texts, have):
    code = path.stem
    head = have.get("", [f"Project-Id-Version: Liquify\nLanguage: {code}\nContent-Type: text/plain; charset=UTF-8\nContent-Transfer-Encoding: 8bit\n"])[0]
    out = ['msgid ""', 'msgstr ""', *(quoted(l + "\n") for l in head.strip().split("\n")), ""]
    for text, (plural, where) in texts.items():
        out += [f"#: {' '.join(where)}", f"msgid {quoted(text)}"]
        forms = have.get(text, [])
        if plural:
            out.append(f"msgid_plural {quoted(plural)}")
            out += [f"msgstr[{i}] {quoted(forms[i] if i < len(forms) else '')}" for i in range(FORMS.get(code, 2))]
        else:
            out.append(f"msgstr {quoted(forms[0] if forms else '')}")
        out.append("")
    path.write_text("\n".join(out))


def main():
    texts = collected()
    if sys.argv[1:2] == ["new"]:
        path = ROOT / "lang" / f"{sys.argv[2]}.po"
        assert not path.exists(), f"{path} is there already"
        write(path, texts, {})
        return print(f"{path}: {len(texts)} texts to translate")
    bad = False
    for path in sorted((ROOT / "lang").glob("*.po")):
        have = read(path)
        missing = [t for t in texts if not any(have.get(t, []))]
        gone = [t for t in have if t and t not in texts]
        print(f"{path.name}: {len(texts)} texts, {len(missing)} not translated, {len(gone)} gone")
        if "--check" in sys.argv:
            bad |= bool(gone) or any(t not in have for t in texts)
            for t in missing[:20]:
                print("   ", quoted(t))
        else:
            write(path, texts, have)
    sys.exit(bad)


if __name__ == "__main__":
    main()
