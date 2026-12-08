"""Makes the score fixtures of the T5 tests (DESIGN §9, §12): our own small scores, converted by the MuseScore
CLI into `.mscz` (what the reader reads) and `.mid` (MuseScore's own unrolling, what the unroller is tested
against). Never made from the band's scores (blind-benchmark rule).

Every written measure holds one note that fills it, with pitch 40 + its 0-based index, so the MIDI export shows
which written measure plays when.

Steps: MusicXML (measures, meters, pickup, repeats, endings, rehearsal marks) → MuseScore → .mscx. MuseScore
4.7's MusicXML import turns segno/coda/D.S./D.C./Fine into plain staff text, so the markers and jumps are then
added to the .mscx as MuseScore 4 writes them (`<Marker>`, `<Jump>`), and MuseScore converts that file into
the .mscz and the .mid.

Usage (MuseScore 4.7 CLI: `$MW_MSCORE`, default `mscore` on the PATH; a Flatpak MuseScore only sees the
folders it was given):
    python3 make_fixtures.py <workdir>
Copies <name>.mscz / <name>.mid next to this script.

`ins_v1.mscz`/`.mid`, `ins_v2.mid` and `odd.mscz`/`.mid` come from the phase-3 review's probe script (MusicXML →
MuseScore 4.7, the same one-note-per-measure scheme with eighths): `ins` is 8 bars of 4/4 (v1) and the same with a
bar inserted (v2); `odd` is a pickup of a quarter, then 7/8, 7/8, 5/4, 6/8, 6/8, 3/4, 4/4.

`mm_rests.mscz` is made by hand in MuseScore 4.7 (a note, five measures of rest, two notes; style "Create
multimeasure rests" on): MuseScore writes the multi-measure rest as an extra `<Measure>` besides the five.
"""
import os
import pathlib
import re
import shutil
import subprocess
import sys

MSCORE = os.environ.get("MW_MSCORE", "mscore")
HERE = pathlib.Path(__file__).resolve().parent
STEPS = ["C", "C", "D", "D", "E", "F", "F", "G", "G", "A", "A", "B"]
ALTER = [0, 1, 0, 1, 0, 0, 1, 0, 1, 0, 1, 0]
DIV = 4  # divisions per quarter


def pitch(midi):
    return (f"<pitch><step>{STEPS[midi % 12]}</step>"
            + (f"<alter>{ALTER[midi % 12]}</alter>" if ALTER[midi % 12] else "")
            + f"<octave>{midi // 12 - 1}</octave></pitch>")


def note_type(quarters):
    return {4: "whole", 3: "half", 2: "half", 1: "quarter"}[quarters]


def measure(i, m, first, number):
    """m: dict with keys q (quarters, default 4), sig (num, den) when it changes, pickup, fwd (start repeat),
    back (times), ending_start (number), ending_stop (number, 'stop'|'discontinue'), reh (text), marks."""
    q = m.get("q", 4)
    attrs = ' implicit="yes"' if m.get("pickup") else ""
    out = [f'<measure number="{number}"{attrs}>']
    if m.get("fwd") or m.get("ending_start"):
        out.append('<barline location="left">')
        if m.get("ending_start"):
            out.append(f'<ending number="{m["ending_start"]}" type="start"/>')
        if m.get("fwd"):
            out.append('<bar-style>heavy-light</bar-style><repeat direction="forward"/>')
        out.append("</barline>")
    if first or m.get("sig"):
        num, den = m.get("sig", (4, 4))
        out.append("<attributes>")
        if first:
            out.append(f"<divisions>{DIV}</divisions><key><fifths>0</fifths></key>")
        out.append(f"<time><beats>{num}</beats><beat-type>{den}</beat-type></time>")
        if first:
            out.append("<clef><sign>G</sign><line>2</line></clef>")
        out.append("</attributes>")
    if m.get("reh"):
        out.append(f'<direction placement="above"><direction-type><rehearsal>{m["reh"]}</rehearsal>'
                   "</direction-type></direction>")
    dots = "<dot/>" if q == 3 else ""
    out.append(f"<note>{pitch(40 + i)}<duration>{q * DIV}</duration>"
               f"<voice>1</voice><type>{note_type(q)}</type>{dots}</note>")
    if m.get("back") or m.get("ending_stop"):
        out.append('<barline location="right">')
        if m.get("back"):
            out.append("<bar-style>light-heavy</bar-style>")
        if m.get("ending_stop"):
            num, kind = m["ending_stop"]
            out.append(f'<ending number="{num}" type="{kind}"/>')
        if m.get("back"):
            times = m["back"]
            t = f' times="{times}"' if times != 2 else ""
            out.append(f'<repeat direction="backward"{t}/>')
        out.append("</barline>")
    out.append("</measure>")
    return "".join(out)


def score(title, measures):
    # MusicXML measure numbers: a pickup is "0", so the first full measure is 1 either way.
    first = 0 if measures[0].get("pickup") else 1
    body = "".join(measure(i, m, i == 0, i + first) for i, m in enumerate(measures))
    return ('<?xml version="1.0" encoding="UTF-8"?>\n'
            '<!DOCTYPE score-partwise PUBLIC "-//Recordare//DTD MusicXML 4.0 Partwise//EN" '
            '"http://www.musicxml.org/dtds/partwise.dtd">\n'
            f'<score-partwise version="4.0"><work><work-title>{title}</work-title></work>'
            '<part-list><score-part id="P1"><part-name>Piano</part-name></score-part></part-list>'
            f'<part id="P1">{body}</part></score-partwise>\n')


# Markers and jumps as MuseScore 4 writes them (measure-level elements).
def marker(style, text, label, kind):
    return (f"<Marker><style>{style}</style><text>{text}</text><label>{label}</label>"
            f"<markerType>{kind}</markerType></Marker>")


def jump(text, to, until, cont):
    return (f"<Jump><style>repeat_right</style><text>{text}</text><jumpTo>{to}</jumpTo>"
            f"<playUntil>{until}</playUntil><continueAt>{cont}</continueAt></Jump>")


SEGNO = marker("repeat_left", "<sym>segno</sym>", "segno", "segno")
CODA = marker("repeat_left", "<sym>coda</sym>", "codab", "codab")
TO_CODA = marker("repeat_right", "To Coda", "coda", "coda")
FINE = marker("repeat_right", "Fine", "fine", "fine")
DS_AL_CODA = jump("D.S. al Coda", "segno", "coda", "codab")
DC_AL_FINE = jump("D.C. al Fine", "start", "fine", "")
DC = jump("D.C.", "start", "end", "")
SECTION_BREAK = "<LayoutBreak><subtype>section</subtype></LayoutBreak>"

# Written measure index = pitch - 40.
FIXTURES = {
    # pickup, plain repeat, 1st/2nd ending, a 2/4 bar, a three-times repeat
    "repeats": [
        {"pickup": True, "q": 1},
        {"reh": "A"}, {},
        {"fwd": True, "reh": "B"}, {"back": 2},
        {},
        {"fwd": True, "reh": "C"}, {"ending_start": "1", "ending_stop": ("1", "stop"), "back": 2},
        {"ending_start": "2", "ending_stop": ("2", "discontinue")},
        {"sig": (2, 4), "q": 2}, {"sig": (4, 4), "reh": "D"},
        {"fwd": True}, {"back": 3},
        {},
    ],
    # the band's typical form: repeat with 1st/2nd ending, segno inside it, To Coda before the endings,
    # D.S. al Coda, coda
    "ds_al_coda": [
        {"reh": "Intro"},
        {"fwd": True, "reh": "Verse"}, {"marks": [SEGNO], "reh": "Chorus"}, {"marks": [TO_CODA]},
        {"ending_start": "1", "ending_stop": ("1", "stop"), "back": 2},
        {"ending_start": "2", "ending_stop": ("2", "discontinue"), "reh": "Solo"},
        {"marks": [DS_AL_CODA]},
        {"marks": [CODA], "reh": "Outro"}, {},
    ],
    # D.C. al Fine with a repeat and endings in the first part, a 3/4 bar after the Fine
    "dc_al_fine": [
        {},
        {"fwd": True}, {"ending_start": "1", "ending_stop": ("1", "stop"), "back": 2},
        {"ending_start": "2", "ending_stop": ("2", "discontinue")},
        {"marks": [FINE]},
        {"sig": (3, 4), "q": 3},
        {"sig": (4, 4), "marks": [DC_AL_FINE]},
    ],
    # two sections (numbering restarts); the second has an end repeat without start repeat and a D.C.: both go
    # to the start of the section
    "sections": [
        {}, {"fwd": True}, {"back": 2}, {"marks": [SECTION_BREAK]},
        {}, {"back": 2}, {"marks": [DC]}, {},
    ],
    # D.S. al Coda whose coda is in the next section (the jump crosses the section break)
    "ds_coda_section": [
        {"q": 1}, {"fwd": True, "marks": [SEGNO]}, {"marks": [TO_CODA]},
        {"ending_start": "1", "ending_stop": ("1", "stop"), "back": 2},
        {"ending_start": "2", "ending_stop": ("2", "discontinue")},
        {"marks": [DS_AL_CODA, SECTION_BREAK]},
        {"marks": [CODA]}, {},
    ],
}


def add_marks(mscx, measures):
    """Inserts each measure's marks right after its `<Measure>` start tag (first staff)."""
    parts = re.split(r"(<Measure(?: [^>]*)?>)", mscx)
    # parts = [before, tag0, body0, tag1, body1, ...]
    for i, m in enumerate(measures):
        if m.get("marks"):
            parts[1 + 2 * i] += "".join(m["marks"])
    return "".join(parts)


def mscore(out, src):
    subprocess.run([MSCORE, "-o", str(out), str(src)], check=True,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def main():
    work = pathlib.Path(sys.argv[1])
    work.mkdir(parents=True, exist_ok=True)
    for name, ms in FIXTURES.items():
        xml = work / f"{name}.musicxml"
        xml.write_text(score(name, ms))
        raw = work / f"{name}.raw.mscx"
        mscore(raw, xml)
        patched = work / f"{name}.mscx"
        patched.write_text(add_marks(raw.read_text(), ms))
        for ext in ("mscz", "mid"):
            out = work / f"{name}.{ext}"
            mscore(out, patched)
            shutil.copy(out, HERE / out.name)
        print(name, len(ms), "measures")


if __name__ == "__main__":
    main()
