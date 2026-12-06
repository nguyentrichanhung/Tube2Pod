# Video hướng dẫn

Dựng lại `Huong-dan-Tube2Pod.mp4` (tiếng Việt, lời đọc OmniVoice). Media nằm ở `/tmp/t2p-video/`, không vào git.

1. Sửa lời ở `script.vi.json`: `text` là phụ đề, `say` là chữ đưa cho TTS (viết theo cách đọc), `shots` là ảnh của đoạn.
2. Tạo giọng (GPU, venv OmniVoice; bỏ qua đoạn đã có, `--force` để làm lại):
   `/home/workspace/omnivoice/.venv/bin/python docs/video/tts.py [--only 03-install --force]`
3. Chụp ảnh 1600×900 theo `capture.md` vào `/tmp/t2p-video/shots/`; che dữ liệu riêng bằng `masks.txt`.
4. Ghép: `python3 docs/video/build.py` (tự kiểm codec, độ dài 120–180 s, độ khớp lời/hình).
5. Đính kèm vào bản phát hành: `gh release upload <tag> /tmp/t2p-video/Huong-dan-Tube2Pod.mp4`.
