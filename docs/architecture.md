# rustcord Architecture & Design

## 1. Tech Stack & Supported Software Interfaces

### Rust Crates
- **TUI & Terminal I/O**: `ratatui 0.30`, `crossterm 0.29` (`event-stream`)
- **Async Runtime & Networking**: `tokio`, `tokio-tungstenite` (pure-Rust TLS via `rustls`/`ring`), `reqwest` (`rustls-tls`)
- **Cryptography & Auth**: `rsa` (2048-bit RSA-OAEP-SHA256), `sha2`, `base64`, `chacha20poly1305` (`XChaCha20Poly1305` AEAD for Discord Voice)
- **QR Rendering**: `qrcode` + `png` (for Kitty Graphics Protocol) with Unicode half-block fallback
- **Voice & Audio**:
  - `libloading` dynamically loads system `libopus.so.0` / `libopus.dylib` at runtime (zero compile-time C headers or `cmake` required).
  - PipeWire / PulseAudio device discovery via `pactl` (with `arecord`/`aplay` fallback) and 48kHz stereo PCM streaming via `parec` / `paplay` (or `pw-record` / `pw-play`).

### Terminal Emulator Interfaces (Kitty & Ghostty)
- **Kitty Graphics Protocol** (`ESC_Ga=T,f=100,...ESC\`): Renders the Discord login QR code as a crisp, chunked base64 PNG directly in the terminal cell area. Automatically detected via `TERM` / `KITTY_WINDOW_ID` / `GHOSTTY_RESOURCES_DIR`, with instant toggle to Unicode half-block rendering (`g` or `--ascii-qr`).
- **Kitty Keyboard Protocol** (`PushKeyboardEnhancementFlags` with `DISAMBIGUATE_ESCAPE_CODES`): Clean, lag-free modifier and special key handling (`Tab`, `Shift+Tab`, `Ctrl+*`, `Esc`, arrows).
- **Synchronized Output** (`CSI ? 2026 h/l`) & **24-bit TrueColor**: Tear-free resizing and crisp visual hierarchy.

### Discord Protocol Interfaces
- **Remote Auth Gateway v2** (`wss://remote-auth-gateway.discord.gg/?v=2`): QR login handshake (`hello`, `init`, `nonce_proof`, `pending_remote_init`, `pending_ticket`, `pending_login`) + REST ticket exchange (`POST /api/v9/users/@me/remote-auth/login`).
- **Discord REST API v9** (`https://discord.com/api/v9`): Current user, DMs, guilds, channels, text-only messages, message send, members.
- **Discord Gateway v9** (`wss://gateway.discord.gg/?v=9&encoding=json`): Real-time messages, guild/channel state, voice states, voice server updates.
- **Discord Voice Gateway v8 + UDP** (`wss://<endpoint>/?v=8`): 74-byte UDP IP discovery, `aead_xchacha20_poly1305_rtpsize` encrypted RTP Opus audio, speaking indicators.

## 2. Layout & Interaction Design

```
┌──────────────────┬───────────────────────────────────┬──────────────────┐
│ DMs & Groups     │  #general                         │ Members / VC (v) │
│ (Top-Left)       │                                   │ (Far-Right)      │
│                  │  Text Chat (Center)               │                  │
├──────────────────┤  - Highest priority on resize     │ Switches to VC   │
│ Servers &        │  - Plain text only (no GIFs)      │ participants on  │
│ Channels         │                                   │ join; toggle w/  │
│ (Bottom-Left)    │ [ Message #general...           ] │ `v` or `Ctrl+V`  │
└──────────────────┴───────────────────────────────────┴──────────────────┘
```

### Responsive Breakpoints (Chat-First)
- **Wide (`width >= 96`)**: Left rail (DMs top + Servers bottom), Center Chat, Right Members.
- **Compact (`64 <= width < 96`)**: Slimmer Left rail + Center Chat; Right Members collapses unless toggled/focused so Chat stays wide.
- **Narrow (`width < 64`)**: Center Chat takes full width; side panels appear only if explicitly focused via `Tab`, preserving chat legibility at every terminal size.

### Navigation & Keybindings
- `Tab` / `Shift+Tab`: Cycle focus between bento boxes (DMs -> Servers -> Chat -> Members).
- `↑` / `↓` + `Enter`: Navigate and select items in the active box (open DM, expand server, open text channel, join/leave voice channel, scroll chat).
- `v` (or `Ctrl+V` in Chat): Toggle far-right panel between **VC Members** and **Server Members**.
- `a` (or `Ctrl+A` anywhere): Open **Audio Device Sub-Menu** (rotational arrow-key selector for Mic & Speaker, `Enter` to apply).
- `Ctrl+M` / `Ctrl+D` / `Ctrl+L`: Mute mic / Deafen / Leave voice channel.
- `Ctrl+Q` (or `q` outside Chat input): Quit cleanly.
