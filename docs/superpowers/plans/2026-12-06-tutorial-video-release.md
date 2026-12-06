# Video hướng dẫn lồng tiếng OmniVoice và phát hành v0.5.0 — kế hoạch thực hiện

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Dựng `Huong-dan-Tube2Pod.mp4` (tiếng Việt, 2–3 phút, phụ đề kèm sẵn, giọng OmniVoice
từ `omnivoice/audio.wav`), phát hành v0.5.0 và đính kèm video vào bản phát hành.

**Architecture:** Kịch bản là file dữ liệu trong repo. Một script Python chạy bằng venv của
OmniVoice đọc kịch bản, tạo một file WAV cho mỗi đoạn và ghi độ dài. Hình là ảnh chụp app thật
cho từng đoạn. Một script shell ghép ảnh + tiếng + phụ đề bằng ffmpeg. Media nằm ở
`/tmp/t2p-video/`, không vào git.

**Tech Stack:** Python 3.10 (`/home/workspace/omnivoice/.venv/bin/python`, có `omnivoice` và CUDA), `engine.synth.OmnivoiceEngine`, ffmpeg/ffprobe, Chrome DevTools MCP, `gh`.

**Spec:** `docs/superpowers/specs/2026-12-06-readme-tunnel-screen-video-design.md` §7, §3

## Global Constraints

- Làm sau khi PR màn hình chia sẻ đã gộp; quay từ bản build của `main`.
- Giọng: `/home/workspace/omnivoice/audio.wav`, `ref_text` = `REF_TEXT` trong `/home/workspace/omnivoice/epub_to_audio.py` (import, không chép lại). Thông số tạo giọng: preset mặc định của engine (`num_step=32`, `guidance_scale=2.0`, `class_temperature=0.0`, `speed=1.0`).
- Không sửa repo `omnivoice`; chỉ import nó qua `sys.path`.
- Video: H.264 + AAC, 1600×900, 30 fps, luồng phụ đề `mov_text` ngôn ngữ `vie`, dài 120–180 giây.
- Không lộ token RSS, IP nhà, URL tunnel thật, mã ghép cặp, dữ liệu cá nhân. Dữ liệu thử nằm trong DATA_DIR riêng ở `/tmp/t2p-video/data`.
- Không bật tunnel thật trong lúc quay trừ khi cần; nếu bật thì tắt và "Xoá thông tin tunnel" ngay sau khi chụp, và che URL trong ảnh.
- Video không vào git, không vào ZIP; chỉ là file đính kèm của release v0.5.0.
- Tự gộp PR và tạo tag được phép (chủ dự án đồng ý).

## Review Focus

1. OmniVoice đọc sai "Tube2Pod", "RSS", "YouTube", "tunnel", "MP3", "Apple Podcasts" → mỗi đoạn có trường `say` viết theo cách đọc; kiểm tra bằng nghe/ASR (Task 3).
2. Lời đọc dài hơn hình hoặc ngược lại → hình mỗi đoạn được kéo đúng bằng độ dài WAV cộng 0,4 giây nghỉ; phụ đề lấy cùng mốc thời gian (Task 3 self-check).
3. Ảnh chụp lộ thông tin riêng (URL feed có token, IP LAN, đường dẫn home) → rà từng ảnh trước khi ghép (Task 2).
4. GPU đang bận (máy dùng chung) → script tạo giọng chạy tuần tự, có thể chạy lại từng đoạn, bỏ qua đoạn đã có WAV.
5. Video phát được trên trình phát phổ biến → `+faststart`, `yuv420p`; kiểm tra bằng `ffprobe` và mở thử trong Chrome.

---

### Task 1: Kịch bản và công cụ tạo giọng

**Files:**
- Create: `docs/video/script.vi.json`
- Create: `docs/video/tts.py`
- Create: `docs/video/README.md` (5–10 dòng: cách chạy lại toàn bộ)

**Interfaces:**
- Produces: `script.vi.json` = mảng `{ "id": "01-intro", "text": "<phụ đề>", "say": "<chữ đưa cho TTS, mặc định = text>", "shots": ["01-intro.png", …] }`.
  `tts.py --script docs/video/script.vi.json --out /tmp/t2p-video/voice [--only ID] [--force]` ghi `<id>.wav` (24 kHz mono) và `durations.json` `{id: seconds}`.

Kịch bản (8–10 đoạn, tổng ~350–450 từ, theo spec §7): giới thiệu Tube2Pod và sơ đồ đi từ YouTube tới điện thoại → tải đúng gói, cài, bấm Cài đặt tải công cụ → nhập chủ sở hữu, tạo show → dán link YouTube, tạo tập, chờ Sẵn sàng, nghe thử → Chia sẻ ra Internet, bật tunnel, sao chép địa chỉ → bật feed RSS, sao chép link, theo dõi trong app podcast → lưu ý địa chỉ tunnel có thể đổi, máy phải luôn bật → kết.

- [ ] **Step 1: Viết test tự kiểm** trong `tts.py` (hàm `validate_script(items) -> None` chạy khi gọi `--check`): id duy nhất, khớp `^\d{2}-[a-z-]+$`; `text` không rỗng; mỗi `shots` không rỗng; tổng số chữ của `say` 300–500.
- [ ] **Step 2: Chạy** `/home/workspace/omnivoice/.venv/bin/python docs/video/tts.py --check --script docs/video/script.vi.json` → lỗi khi chưa có kịch bản.
- [ ] **Step 3: Viết** `script.vi.json` và phần tạo giọng của `tts.py`: thêm `/home/workspace/omnivoice` vào `sys.path`, `from epub_to_audio import REF_TEXT`, dựng `VoiceProfile` như `make_voice_profile` (đo `measure_reference`), `OmnivoiceEngine().load()`, `make_voice`, `generate([say], voice, presets["balanced"])` với preset từ `engine.presets.load_presets`; ghi WAV bằng `soundfile`; bỏ qua đoạn đã có file trừ khi `--force`.
- [ ] **Step 4: Chạy** `--check` → OK; rồi tạo giọng cho đoạn đầu `--only 01-intro`, nghe thử file. Sau đó chạy toàn bộ; `durations.json` có đủ id, tổng 110–170 giây.
- [ ] **Step 5: Commit** `docs(video): Vietnamese tutorial script and OmniVoice narration tool`.

### Task 2: Chụp hình từ app thật

**Files:**
- Create: `docs/video/capture.md` (danh sách ảnh cần chụp theo `shots`, URL, thao tác trước khi chụp)

- [ ] **Step 1: Build và chạy** `main`: `cargo build --release --locked --bin tube2pod`; cấu hình thử `/tmp/t2p-video/tube2pod.env` từ `deploy/portable.env.example` với `DATA_DIR=/tmp/t2p-video/data`; chạy `target/release/tube2pod --config /tmp/t2p-video/tube2pod.env`.
- [ ] **Step 2: Tạo dữ liệu thử** qua giao diện: chủ sở hữu "Tube2Pod Demo" / `demo@example.com`, một show, một tập từ video mẫu trong README (`https://www.youtube.com/watch?v=LnVhJy4yzYQ`). Nếu YouTube chặn, dùng tập fixture có sẵn của test và ghi lại trong `capture.md`.
- [ ] **Step 3: Chụp** từng ảnh trong `shots` bằng Chrome DevTools MCP ở viewport 1600×900, lưu `/tmp/t2p-video/shots/<tên>.png`. Ảnh bước tải/cài: trang Releases của GitHub và trang `desktop_setup` của app.
- [ ] **Step 4: Rà từng ảnh**: không có token trong URL feed (che bằng ffmpeg `drawbox`/`boxblur` trong Task 3 nếu không tránh được), không IP LAN, không đường dẫn home. Ghi danh sách vùng cần che vào `capture.md` dạng `<tên ảnh>: x,y,w,h`.
- [ ] **Step 5: Commit** `docs(video): capture checklist`.

### Task 3: Ghép video, phụ đề và kiểm tra

**Files:**
- Create: `docs/video/build.sh`

**Interfaces:**
- Consumes: `script.vi.json`, `/tmp/t2p-video/voice/<id>.wav`, `durations.json`, `/tmp/t2p-video/shots/*.png`, vùng che trong `capture.md`.
- Produces: `/tmp/t2p-video/Huong-dan-Tube2Pod.mp4`, `/tmp/t2p-video/Huong-dan-Tube2Pod.srt`.

- [ ] **Step 1: Viết** `build.sh`: với mỗi đoạn, thời lượng = `durations[id] + 0.4`; chia đều cho các ảnh trong `shots`, mỗi ảnh fade 0,3 giây; nối đoạn; ghép audio (WAV nối + 0,4 giây lặng sau mỗi đoạn, chuẩn hoá `loudnorm=I=-16`); tạo SRT từ `text` với mốc cộng dồn; mux `-c:v libx264 -pix_fmt yuv420p -r 30 -c:a aac -b:a 128k -c:s mov_text -metadata:s:s:0 language=vie -movflags +faststart`. Cuối script tự kiểm: `ffprobe` thấy đủ ba luồng h264/aac/mov_text, độ dài trong 120–180 giây, độ lệch giữa độ dài video và tổng `durations + 0.4×n` < 0,5 giây; sai thì `exit 1`.
- [ ] **Step 2: Chạy** `bash docs/video/build.sh` → tự kiểm PASS.
- [ ] **Step 3: Kiểm tra phát âm**: chép lời bằng faster-whisper trong venv omnivoice (`WhisperModel("small", device="cpu")`, language `vi`) trên từng WAV, so với `text`; đoạn nào lệch tên riêng/từ khoá thì sửa `say`, chạy lại `tts.py --only <id> --force` và `build.sh`. Nghe lại toàn bộ một lượt.
- [ ] **Step 4: Xem lại** video trong Chrome (mở file qua MCP), tua qua từng đoạn: hình khớp lời, phụ đề hiện, không lộ dữ liệu riêng.
- [ ] **Step 5: Commit** `docs(video): ffmpeg build script with self-checks`, đẩy nhánh `docs/tutorial-video`, PR, CI xanh, gộp.

### Task 4: Phát hành v0.5.0 kèm video

**Files:**
- Modify: `Cargo.toml`, `Cargo.lock`, `deploy/installers/package.sh`, `deploy/installers/tube2pod.iss` (đổi `0.4.0` → `0.5.0` như commit `104430b`)

- [ ] **Step 1: Nhánh** `chore/release-0.5.0` từ `main`, đổi phiên bản ở bốn file, `cargo build --locked` cập nhật lock; `grep -rn "0\.4\.0" Cargo.toml deploy/installers` → không còn.
- [ ] **Step 2: PR, CI xanh, gộp**; tag `v0.5.0` trên commit gộp, `git push origin v0.5.0` → workflow Release chạy. Nếu một job lỗi vì test chập chờn đã biết (tunnel trên macOS), chạy lại job đó một lần; lỗi khác thì dừng và báo.
- [ ] **Step 3: Đính kèm video**: `gh release upload v0.5.0 /tmp/t2p-video/Huong-dan-Tube2Pod.mp4`; nếu release ở dạng draft thì kiểm tra đủ 4 gói + video rồi publish.
- [ ] **Step 4: Kiểm tra**: `curl -sIL https://github.com/nguyentrichanhung/Tube2Pod/releases/latest/download/Huong-dan-Tube2Pod.mp4` → 200 và `content-length` bằng kích thước file; link video trong ba README mở được.
