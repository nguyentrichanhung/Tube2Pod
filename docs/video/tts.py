#!/usr/bin/env python3
"""Narrate docs/video/script.vi.json with OmniVoice, one WAV per segment.

Run with the OmniVoice venv:
    /home/workspace/omnivoice/.venv/bin/python docs/video/tts.py --check
    /home/workspace/omnivoice/.venv/bin/python docs/video/tts.py --out /tmp/t2p-video/voice [--only ID] [--force]
"""
from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

OMNIVOICE = Path("/home/workspace/omnivoice")
HERE = Path(__file__).resolve().parent


def validate_script(items: list[dict]) -> None:
    ids = [item.get("id", "") for item in items]
    assert len(ids) == len(set(ids)), "duplicate id"
    for item in items:
        assert re.fullmatch(r"\d{2}-[a-z-]+", item["id"]), f"bad id {item['id']!r}"
        assert item.get("text", "").strip(), f"{item['id']}: empty text"
        assert item.get("shots"), f"{item['id']}: no shots"
    words = sum(len(item.get("say", item["text"]).split()) for item in items)
    assert 300 <= words <= 650, f"narration has {words} words, want 300-650"


def narrate(items: list[dict], out: Path, only: str | None, force: bool) -> None:
    sys.path.insert(0, str(OMNIVOICE))
    import soundfile as sf
    from engine.assembler import TARGET_RMS, read_audio
    from engine.models import VoiceProfile
    from engine.presets import load_presets
    from engine.quality import DEFAULT_THRESHOLDS, measure_reference
    from engine.synth import OmnivoiceEngine
    from epub_to_audio import REF_TEXT

    out.mkdir(parents=True, exist_ok=True)
    todo = [i for i in items if (only is None or i["id"] == only)
            and (force or not (out / f"{i['id']}.wav").exists())]
    if todo:
        ref = OMNIVOICE / "audio.wav"
        audio, sr = read_audio(ref)
        rms, f0 = measure_reference(audio, sr, DEFAULT_THRESHOLDS)
        engine = OmnivoiceEngine()
        engine.load()
        voice = engine.make_voice(VoiceProfile(ref.stem, ref, REF_TEXT, ref_rms=rms or TARGET_RMS, ref_f0_hz=f0))
        params = load_presets()["balanced"]
        for item in todo:
            wav = engine.generate([item.get("say", item["text"])], voice, params)[0]
            sf.write(out / f"{item['id']}.wav", wav, engine.sample_rate)
            print(f"{item['id']}: {len(wav) / engine.sample_rate:.2f}s", flush=True)
    durations = {}
    for item in items:
        path = out / f"{item['id']}.wav"
        if path.exists():
            durations[item["id"]] = round(sf.info(str(path)).duration, 3)
    (out / "durations.json").write_text(json.dumps(durations, indent=2))


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--script", type=Path, default=HERE / "script.vi.json")
    p.add_argument("--out", type=Path, default=Path("/tmp/t2p-video/voice"))
    p.add_argument("--only")
    p.add_argument("--force", action="store_true")
    p.add_argument("--check", action="store_true", help="validate the script and exit")
    args = p.parse_args()
    items = json.loads(args.script.read_text())
    validate_script(items)
    if args.check:
        print(f"ok: {len(items)} segments")
        return
    narrate(items, args.out, args.only, args.force)


if __name__ == "__main__":
    main()
