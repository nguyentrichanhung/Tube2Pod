#!/usr/bin/env python3
"""Assemble the tutorial video from screenshots, narration WAVs and the script.

    python3 docs/video/build.py [--work /tmp/t2p-video]

Inputs under --work: voice/<id>.wav + voice/durations.json (tts.py), shots/<name>.png.
Optional docs/video/masks.txt lines `<shot.png>: x,y,w,h` paint boxes over private data.
Outputs: <work>/Huong-dan-Tube2Pod.mp4 and .srt. Exits non-zero if the self-check fails.
"""
from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
W, H, FPS, GAP, FADE = 1600, 900, 30, 1.2, 0.3
BG = "0xf7f7f5"


def run(*cmd: str) -> str:
    return subprocess.run(cmd, check=True, capture_output=True, text=True).stdout


def srt_time(t: float) -> str:
    ms = round(t * 1000)
    return f"{ms // 3600000:02}:{ms // 60000 % 60:02}:{ms // 1000 % 60:02},{ms % 1000:03}"


def masks() -> dict[str, list[tuple[int, int, int, int]]]:
    out: dict[str, list[tuple[int, int, int, int]]] = {}
    path = HERE / "masks.txt"
    if path.exists():
        for line in path.read_text().splitlines():
            if line.strip() and not line.startswith("#"):
                name, box = line.split(":", 1)
                x, y, w, h = (int(v) for v in box.split(","))
                out.setdefault(name.strip(), []).append((x, y, w, h))
    return out


def main() -> None:
    p = argparse.ArgumentParser()
    # Fixed scratch dir shared with tts.py and capture.md; single-user dev machine.
    p.add_argument("--work", type=Path, default=Path("/tmp/t2p-video"))  # noqa: S108
    work = p.parse_args().work
    items = json.loads((HERE / "script.vi.json").read_text())
    durations = json.loads((work / "voice/durations.json").read_text())
    boxes = masks()
    clips_dir = work / "clips"
    clips_dir.mkdir(parents=True, exist_ok=True)

    clips, srt, t, frames_total = [], [], 0.0, 0
    for idx, item in enumerate(items, 1):
        seg = durations[item["id"]] + GAP
        seg_frames = round((t + seg) * FPS) - frames_total
        per = [seg_frames // len(item["shots"])] * len(item["shots"])
        per[-1] += seg_frames - sum(per)
        for n, (shot, frames) in enumerate(zip(item["shots"], per, strict=True)):
            secs = frames / FPS
            vf = [f"scale={W}:{H}:force_original_aspect_ratio=decrease",
                  f"pad={W}:{H}:(ow-iw)/2:(oh-ih)/2:color={BG}"]
            vf += [f"drawbox=x={x}:y={y}:w={w}:h={h}:color=white@1:t=fill" for x, y, w, h in boxes.get(shot, [])]
            vf += [f"fade=in:st=0:d={FADE}", f"fade=out:st={secs - FADE:.3f}:d={FADE}", "format=yuv420p"]
            clip = clips_dir / f"{item['id']}-{n}.mp4"
            run("ffmpeg", "-y", "-loglevel", "error", "-loop", "1", "-framerate", str(FPS), "-i", str(work / "shots" / shot),
                "-vf", ",".join(vf), "-frames:v", str(frames), "-c:v", "libx264", "-preset", "medium", "-crf", "20", str(clip))
            clips.append(clip)
        srt.append(f"{idx}\n{srt_time(t)} --> {srt_time(t + durations[item['id']])}\n{item['text']}\n")
        frames_total += seg_frames
        t = frames_total / FPS

    (work / "clips.txt").write_text("".join(f"file '{c}'\n" for c in clips))
    srt_path = work / "Huong-dan-Tube2Pod.srt"
    srt_path.write_text("\n".join(srt))

    wavs = [work / "voice" / f"{i['id']}.wav" for i in items]
    inputs = [a for w in wavs for a in ("-i", str(w))]
    graph = "".join(f"[{n}:a]aresample=48000,apad=pad_dur={GAP}[a{n}];" for n in range(len(wavs)))
    graph += "".join(f"[a{n}]" for n in range(len(wavs))) + f"concat=n={len(wavs)}:v=0:a=1,loudnorm=I=-16:TP=-1.5[aout]"
    audio = work / "narration.m4a"
    run("ffmpeg", "-y", "-loglevel", "error", *inputs, "-filter_complex", graph, "-map", "[aout]", "-c:a", "aac", "-b:a", "128k", str(audio))

    out = work / "Huong-dan-Tube2Pod.mp4"
    run("ffmpeg", "-y", "-loglevel", "error", "-f", "concat", "-safe", "0", "-i", str(work / "clips.txt"), "-i", str(audio), "-i", str(srt_path),
        "-map", "0:v", "-map", "1:a", "-map", "2:s", "-c:v", "copy", "-c:a", "copy", "-c:s", "mov_text",
        "-metadata:s:s:0", "language=vie", "-metadata", "title=Hướng dẫn Tube2Pod", "-movflags", "+faststart", str(out))

    probe = json.loads(run("ffprobe", "-v", "error", "-show_entries", "format=duration:stream=codec_name,width,height",
                           "-of", "json", str(out)))
    codecs = sorted(s["codec_name"] for s in probe["streams"])
    length = float(probe["format"]["duration"])
    expected = sum(durations[i["id"]] + GAP for i in items)
    problems = []
    if codecs != ["aac", "h264", "mov_text"]:
        problems.append(f"streams {codecs}")
    if not 120 <= length <= 180:
        problems.append(f"length {length:.1f}s outside 120-180s")
    if abs(length - expected) >= 0.5:
        problems.append(f"length {length:.2f}s vs narration {expected:.2f}s")
    print(f"{out}: {length:.1f}s, {codecs}")
    if problems:
        sys.exit("self-check FAILED: " + "; ".join(problems))
    print("self-check ok")


if __name__ == "__main__":
    try:
        main()
    except FileNotFoundError as exc:
        sys.exit(f"missing input: {exc.filename} (run tts.py and capture the shots first)")
    except subprocess.CalledProcessError as exc:
        sys.exit(f"{exc.cmd[0]} failed: {exc.stderr.strip()[-500:]}")
    except (ValueError, KeyError) as exc:
        sys.exit(f"bad input (script.vi.json, durations.json or masks.txt): {exc!r}")
