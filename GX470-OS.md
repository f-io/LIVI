# GX 470 OS — Custom Tesla-Style Infotainment & Agent Cockpit

A standalone, native-first vertical (`1080×1920`) infotainment system for the 2009 Lexus GX 470 built on top of `gx470-ui` ([app.slint](native/crates/gx470-ui/ui/app.slint)), `gx470-canbox` ([protocol.rs](native/crates/gx470-canbox/src/protocol.rs)), and LIVI—designed to eliminate dependence on CarPlay and Android Auto while keeping offline resilience in the backcountry.

---

## 1. Overview & Hardware Target

* **Primary Compute:** Raspberry Pi 5 (8 GB RAM, quad-core Cortex-A76, VideoCore VII GPU with OpenGL ES 3.1 / Vulkan). Target the **8 GB RAM** model, not the 4 GB model.
* **Display:** Portrait `1080×1920` (9:16) touchscreen above the persistent [`Gx470ClimateDock`](native/crates/gx470-ui/ui/climate_dock.slint).
* **Design Language:** Dual-mode [`GxTheme`](native/crates/gx470-ui/ui/theme.slint) — **Obsidian Dark** (`#08080b`) at night and **Daylight Platinum** (`#eaedf2`) during the day, driven automatically by the vehicle's `ILL+` light sensor.

### Pi 5 (8 GB) RAM Budget

| Component | Est. RAM | Notes |
| :--- | :--- | :--- |
| Linux / Wayland (`labwc` or `wayfire`) + Tailscale | ~280 MB | OS, PipeWire audio, `tailscaled`, `gpsd` |
| `gx470-ui` (Slint `femtovg`) + `livid` + `gx470-canbox` | ~140 MB | Native UI, CANbus UART, Bluetooth HFP/AVRCP |
| Shared Chromium Runtime (MapLibre + hidden YT Music) | ~450 MB | Single browser process powering 3D map & `music.youtube.com` |
| Local Voice Front-End (`openWakeWord` + `whisper.cpp` + `Piper`) | ~280 MB | `tiny.en` STT (~0.4s) + local neural TTS |
| **Total Active Footprint** | **~1.15–1.5 GB** | Leaves >6.4 GB headroom for map tile caching & dashcam |

### Hardware Bill of Materials (BOM)

| Part | Purpose | Notes |
| :--- | :--- | :--- |
| **Raspberry Pi 5 (8 GB)** + active cooler | Headunit compute | Target the 8 GB RAM model (not 4 GB); NVMe HAT or high-endurance A2 microSD for offline maps & dashcam |
| **USB u-blox M8/M10 GPS Puck (5–10 Hz)** | Smooth 3D map heading & speed | ~$20, tucked under dash top, read via `gpsd` |
| **Echo-Canceling USB Mic** | In-cabin voice input | Directional/conference puck (e.g., ReSpeaker USB) near visor/mirror |
| **Timed 12V→5V Automotive Power Module** | Clean ignition-off shutdown | CarPiHAT / Mausberry / PiJuice; holds power 2–5 min after key-off for Tailscale sync |
| **USB Dashcam** | Loop recording (`REC`) | Wired to `Gx470State.dashcam-rec` and auto-uploaded at home |
| **I2C IMU (`BNO085`)** *(optional)* | 3D Pitch & Roll inclinometer | ~$10 GPIO add-on for off-road / overland telemetry |
| **I2C Lux Sensor (`VEML7700`)** *(optional)* | Ambient brightness + rain override | ~$3 GPIO add-on to prevent daytime rain headlights from forcing dark mode |

---

## 2. System Architecture (Pi 5 ↔ Tailscale ↔ Home Linux Server)

Heavy AI, messaging bridges, media libraries, and tile/routing servers run on an always-on **Home Linux Server** over **Tailscale**, keeping the Pi 5 cool, fast, and responsive even when cell coverage drops.

```text
┌───────────────────────────────────────────────────────────────────────────┐
│                           LEXUS GX 470 (Pi 5 8GB)                         │
│                                                                           │
│  ┌─────────────────────────┐    ┌──────────────────────────────────────┐  │
│  │ gx470-ui (Slint)        │◄──►│ gx470-canbox (UART 0x2E)             │  │
│  │  • Map-First Home       │    │  • Climate, Vitals, Gear (D/P/R)     │  │
│  │  • Gx470ClimateDock     │    │  • Steering Keys + ILL+ (0x14)       │  │
│  │  • YT Music / T3 / SMS  │    └──────────────────────────────────────┘  │
│  └───────────┬─────────────┘                                              │
│              │                                                            │
│  ┌───────────▼─────────────┐    ┌──────────────────────────────────────┐  │
│  │ Shared Chromium Runtime │    │ Local Voice + Offline Router         │  │
│  │  • MapLibre GL JS (3D)  │    │  • openWakeWord / Steering PTT       │  │
│  │  • Hidden YTM Player    │    │  • whisper.cpp + Piper TTS           │  │
│  └─────────────────────────┘    └──────────────────┬───────────────────┘  │
└────────────────────────────────────────────────────┼──────────────────────┘
                                                     │ Tailscale (Hotspot / USB)
┌────────────────────────────────────────────────────▼──────────────────────┐
│                       HOME LINUX SERVER (Tailscale)                       │
│  • T3 Code WebSocket Server (Antigravity Subscription)                    │
│  • Local Chat LLM (Ollama / llama.cpp + SearXNG) — $0/mo                  │
│  • Google Messages RCS Bridge (libgm / mautrix-gmessages)                 │
│  • Self-Hosted Maps & Routing (Protomaps / Martin + Valhalla)             │
│  • Media, Home Assistant (Garage), Dashcam Sync & Route Queue             │
└───────────────────────────────────────────────────────────────────────────┘
```

### Phone Internet & Offline Resilience
* **Connectivity:** Auto-join phone Wi-Fi Hotspot via `NetworkManager` (paired with an iOS Shortcut: *When Bluetooth connects to GX 470 → Personal Hotspot ON*), with **USB Tethering** (`ipheth` / Android RNDIS) as a simultaneous charging + data backup.
* **Non-Blocking Rule:** Every Tailscale call uses short timeouts and falls back to local Pi 5 caches (`.pmtiles`, `gx470-canbox` voice rules, Bluetooth AVRCP) so cellular dead zones never stall the UI.

---

## 3. Tesla-Style Native Navigation

* **3D Vector Map:** **MapLibre GL JS** (in the shared Chromium layer composited under/alongside Slint) with 50–60° 3D perspective tilt, heading-up rotation, subtle 3D buildings, and a glowing route line with live traffic coloring.
* **1-Tap Map Layers:** Switch between **Vector** (Obsidian Dark / Daylight Platinum), **Satellite**, and **Overland Topo / USFS Trails**.
* **Routing & Search:**
  * **Online:** Mapbox Directions API + Search Box (or Google Places) for live traffic, lane guidance, and accurate business search.
  * **Offline Fallback:** Local regional **Protomaps `.pmtiles`** on the Pi 5 + self-hosted **Valhalla** (on the home server over Tailscale, or regional Valhalla on-device) for uninterrupted mountain/trail routing.
* **Phone-to-Car Share:** Share any Apple/Google Maps pin from your phone to a tiny Tailscale endpoint on your home server; the Pi pulls queued destinations on boot and starts routing automatically.
* **Spoken Guidance:** **Piper TTS** on the Pi 5 speaks turn prompts while briefly ducking media audio through PipeWire.

---

## 4. YouTube Music & Media

* **Native Obsidian Media Drawer:** Renders playlists (*Late Night Drive*, *Overland Mix*, *Supermix*, *Liked Songs*), full search, album art, Up Next queue, and transport controls natively in `gx470-ui`—no cluttered web page on the dash.
* **Playback Engine:** A hidden, persistent authenticated `music.youtube.com` session inside the shared Chromium runtime bridged over a local WebSocket (`gx470-ytm`) to Rust. Audio flows through PipeWire / LIVI EQ and responds to GX 470 steering-wheel keys.
* **Offline Backcountry Fallbacks:**
  * **Bluetooth AVRCP:** 1-tap switch to play your phone's official offline YouTube Music downloads when out of cell range.
  * **Home Server Sync:** Stream **Navidrome / Jellyfin / Audiobookshelf** over Tailscale, with automatic driveway Wi-Fi sync to Pi 5 storage.

---

## 5. Voice Assistant & T3 Code (Antigravity) Integration

### Local Pi 5 Voice Front-End (Always Works Offline)
* **Triggers:** Steering-wheel Voice button (`SteeringKey::Voice`) or lightweight `openWakeWord` (*"Hey GX"*).
* **STT & TTS:** `whisper.cpp` (`tiny.en`) transcribes in ~0.4s locally; **Piper TTS** (or **Kokoro-82M**) speaks replies.
* **Instant Car Commands:** Local Rust intent router executes climate commands (*"Set driver temp to 68"*, *"Turn on front defrost"*), reads vitals (*"What's my transmission temp?"*), controls YouTube Music, or locks dashcam clips with zero internet.

### T3 Code (`pingdotgg/t3code`) Over Tailscale
* Connects `gx470-ui` directly to your **T3 Code WebSocket server** on the home Linux box, driving your existing **Antigravity subscription**.
* **Driving Mode:** Top status indicator (`T3 · 1`) + voice chime when an agent finishes or hits a permission gate, with 1-tap or spoken **`Approve` / `Deny` / `Follow-up`**.
* **Parked Mode (`Gear = P`):** Unlocks the full thread list, concise diffs, and agent output viewer.

### Conversational AI Options (Zero Extra API Spend)

| Mode | How It Works | Cost | Best For |
| :--- | :--- | :--- | :--- |
| **Option A: Local Home LLM + T3 Hook** | **Ollama / `llama.cpp`** (+ **SearXNG** for web lookup) on your home Linux server with a `handoff_to_t3(...)` tool call. | **\$0/mo** | Pure self-hosted privacy; quick Q&A escalates seamlessly to T3 Code / Antigravity when coding or multi-step work is needed. |
| **Option B: Gemini Live API + T3 Hook** | Bidirectional audio WebSocket (`gemini-live`) with Google Search grounding + tool calling for `gx470-canbox` and `handoff_to_t3(...)`. | **Covered by \$100/mo Google AI Ultra (20x) credits** | Natural, interruptible voice-to-voice conversations (~300–500 ms latency) while driving; falls back to local `whisper.cpp` offline. |

---

## 6. Communications (Google Messages & Phone Calls)

* **Google Messages (SMS & RCS):** Run a `libgm` / `mautrix-gmessages` bridge on your home Linux server feeding `gx470-ui` over Tailscale (with **Bluetooth MAP** via `BlueZ obexd` as an offline fallback). Incoming texts pop a clean floating toast, **Piper TTS** reads them aloud, and steering-wheel PTT dictates replies.
* **Hands-Free Calls:** Powered by the existing `livi-hfp` Bluetooth HFP stack in this repo, surfaced as a floating obsidian call card.

---

## 7. GX 470 Vehicle Hardware Integration (`gx470-canbox`)

* **Auto Light/Dark Mode (`ILL+` Light Sensor):**
  * Hooks directly into `DecodedEvent::Headlights(bool)` (`0x14`) already decoded in [protocol.rs](native/crates/gx470-canbox/src/protocol.rs) and stored in [`VehicleTelemetry.headlights_on`](native/crates/gx470-canbox/src/state.rs) (with a direct `ILL+` 12V optocoupler GPIO tap and optional `VEML7700` I2C lux sensor as upgrades).
  * Automatically flips `GxTheme` (Obsidian Dark ↔ Daylight Platinum), MapLibre day/night vector styles, and display backlight PWM together with a ~2–3s overpass debounce.
* **Climate & Vitals:** Persistent `Gx470ClimateDock` with drag-scrubbable fan speed, dual-zone temp steppers, defrost/recirc tiles, and live **Transmission**, **Coolant**, and **Battery** bars (plus customizable overheat/low-voltage alerts).
* **Gear-Aware UX:**
  * **Drive (`D`):** Large touch targets, voice-first controls, minimal glanceable overlays.
  * **Park (`P`):** Full T3 diff inspection, full YouTube Music browsing, OBD-II fault code reader/clearer, and video playback.
  * **Reverse (`R`):** Instant full-screen rear camera (`Gx470CameraView`).
* **GX 470 Extras:**
  * **Overland Page:** Live 3D Pitch & Roll inclinometer (`BNO085` IMU), GPS elevation, and 1-tap GPX trail recorder.
  * **Smart Dashcam (`REC`):** Rolling loop recording; say *"Save clip"* to lock the last 2 minutes and auto-upload over Tailscale when parked at home.
  * **Geofenced HomeLink:** Floating **"Open Garage"** pill triggered via Home Assistant over Tailscale within 400 ft of home.
  * **Calendar Nav Pill:** 1-tap **"Navigate to [Next Event]"** prompt on startup when an upcoming calendar event has an address.

---

## 8. UI Directions & Phased Build Roadmap

Three divergent UI layouts for the `1080×1920` Map-First Home Dashboard are prototyped in [tmp/gx470-os-prototype.html](tmp/gx470-os-prototype.html):

1. **Spatial:** Full-bleed floating Tesla map with ephemeral corner pills and a single half-height slide-up sheet.
2. **Split:** Persistent 55/45 upper map + structured lower glass deck with a `clip-path` segmented switcher (`Drive` / `Music` / `T3` / `SMS`) and a *Map Focus* collapse handle.
3. **Dynamic:** Voice-first morphing Top Command Island (`Nav` ↔ `Voice` ↔ `Priority` interrupt) + ultra-calm bottom horizon bar.

### Build Roadmap
* **Phase 1 — UI & Theme Foundation:** Promote chosen prototype layout into `gx470-ui`, add Light/Dark reactive tokens to `theme.slint`, and wire `0x14` `Headlights(bool)` in `canbox.rs`.
* **Phase 2 — Map & YouTube Music Runtime:** Set up Pi 5 Wayland + shared Chromium runtime (`MapLibre GL JS` + hidden `music.youtube.com` bridge), USB 10 Hz GPS (`gpsd`), and offline `.pmtiles`.
* **Phase 3 — Voice & Tailscale Services:** Deploy `whisper.cpp` + `Piper TTS` on Pi 5, connect Tailscale to Home Server (`T3 Code` WebSocket, Ollama/Gemini Live voice bridge, Google Messages RCS, route queue, dashcam sync).
* **Phase 4 — Vehicle Hardware Polish:** Install timed ignition power module, echo-canceling mic, optional `BNO085` IMU + `VEML7700` lux sensor, and Home Assistant geofence triggers.
