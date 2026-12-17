<div align="center">

<img src="./assets/docs/limusic-github-image.png" alt="Vibratunes Banner" width="100%">

# Vibratunes

**A native cross-platform YouTube Music client with offline downloads. Rust + Tauri 2, ad-free, no Electron.**

<p align="center">
  <img alt="License" src="https://img.shields.io/badge/License-GPL_v3-blue.svg?style=for-the-badge">
  <img alt="Tauri 2" src="https://img.shields.io/badge/Tauri_2-24C8D8?style=for-the-badge&logo=tauri&logoColor=white">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-000000?style=for-the-badge&logo=rust&logoColor=white">
  <br>
  <img alt="Linux" src="https://img.shields.io/badge/Linux-FCC624?style=for-the-badge&logo=linux&logoColor=black">
  <img alt="Windows" src="https://img.shields.io/badge/Windows-0078D6?style=for-the-badge&logo=windows&logoColor=white">
  <img alt="macOS" src="https://img.shields.io/badge/macOS-000000?style=for-the-badge&logo=apple&logoColor=white">
  <img alt="Android" src="https://img.shields.io/badge/Android-3DDC84?style=for-the-badge&logo=android&logoColor=white">
</p>

**Vibratunes** talks directly to YouTube's internal API and plays audio through libmpv: no bundled
browser runtime, no backend server, and no ads. Built on top of [Limusic](https://github.com/SimoHypers/limusic) and [Metrolist](https://github.com/mostafaalagamy/Metrolist), Vibratunes enhances the experience with full offline song downloads, an embedded WireGuard/WARP tunnel for bypassing stream throttling, and Android cross-platform support.

</div>

---

## Features

<table>
<tr>
<td width="50%" valign="top">

**Listening & Offline**

- **Offline downloads**: save tracks with full metadata and high-res cover art
- Ad-free playback directly from YouTube's API
- Gapless transitions with loudness normalization
- Radio and automix to keep the queue going
- Music videos, live streams, and podcasts
- Pitch, tempo, and audio effects with equalizer presets
- Local music file playback

</td>
<td width="50%" valign="top">

**Privacy & Connectivity**

- **Embedded WARP tunnel**: toggle a built-in Cloudflare WireGuard proxy from Settings to bypass geo-blocking or network throttling
- Last.fm and ListenBrainz scrobbling
- Discord Rich Presence integration
- Listen Together synchronized rooms with friends
- Multi-device linking and remote session control

</td>
</tr>
<tr>
<td valign="top">

**Lyrics & AI Karaoke**

- Synced word-by-word lyrics with live highlighting
- Duets, romanization, background vocals, and translations
- Multi-source fallback (LRCLIB, Boidu, Kugou, Netease, etc.)
- **AI Karaoke**: real-time vocal separation running on-device (DirectML, Vulkan, CoreML)
- Built-in lyric sync editor

</td>
<td valign="top">

**Your Library**

- Dynamic theme colors extracted from album artwork
- Material You and system palette integration (pywal, wallust, Matugen)
- Custom accent colors, fonts, and application icons
- Multilingual interface supporting over 19 languages

</td>
</tr>
</table>

---

## Screenshots

<table>
  <tr>
    <td><img src="assets/screen-playlist.webp" alt="Playlist view in Vibratunes"></td>
    <td><img src="assets/screen-lyrics.webp" alt="Word-by-word synchronized lyrics"></td>
  </tr>
  <tr>
    <td><img src="assets/screen-album.webp" alt="Album page with adaptive colors"></td>
    <td><img src="assets/screen-video.webp" alt="Music video playback alongside lyrics"></td>
  </tr>
</table>

---

## Build & Install

Vibratunes provides an automated cross-platform build and install script:

### Quick Install (Arch Linux, Fedora, Ubuntu/Debian, macOS, Windows)

```bash
# Clone the repository
git clone https://github.com/2vil/vibratunes.git
cd vibratunes

# Install frontend dependencies
pnpm --dir ui install

# Build release package and install on your system
pnpm build:install:run
```

The script automatically detects your distribution/OS:
- **Arch / Manjaro**: builds a native `.pkg.tar.zst` with desktop entry and installs via `pacman -U`.
- **Fedora / RHEL**: builds and installs an `.rpm` package via `dnf`.
- **Debian / Ubuntu**: builds and installs a `.deb` package via `apt`.
- **macOS**: builds a `.app` bundle and copies it to `/Applications`.
- **Windows**: builds an NSIS setup installer and runs it.
- **Android**: run `pnpm build:install:android` to compile the release APK and install via `adb`.

### Building Manually from Source

**Dependencies (Linux)**:
```bash
# Arch Linux
sudo pacman -S mpv webkit2gtk-4.1 gtk3 base-devel

# Fedora
sudo dnf install mpv-libs mpv-libs-devel webkit2gtk4.1-devel gcc gcc-c++ make openssl-devel librsvg2-devel

# Ubuntu / Debian
sudo apt install libmpv-dev libwebkit2gtk-4.1-dev build-essential libssl-dev librsvg2-dev
```

**Compilation**:
```bash
pnpm --dir ui build
cargo tauri build
```

---

## Scrobbling & Discord

Last.fm lives in the title bar, next to the window controls, and ListenBrainz connects from
Settings ▸ Scrobbling. Both get the same cleaned-up track (the tab's preview shows what each
play counts as).

- **Last.fm**: click the Last.fm mark, approve Vibratunes in the browser tab that
  opens, and you're connected for good. Tracks scrobble at the halfway point (or
  four minutes, whichever comes first), which is Last.fm's own rule. Click again
  to see the account or disconnect.
- **ListenBrainz**: open the Scrobbling settings, paste the user token from
  [listenbrainz.org/settings](https://listenbrainz.org/settings/) and connect.
  Plays submit as `playing_now` on start and one `single` listen at the same
  halfway-or-four-minutes point. A new MetaBrainz account has to verify its email first, or
  ListenBrainz turns every listen away (the Scrobbling tab says so).
- **Discord**: click the Discord mark to toggle Rich Presence. Green dot means
  it's live. The card shows the track, artist, album art, and a progress bar, and
  it disappears when you pause.

Last.fm needs your own API credentials, and they are not in the repo. Get a key at
[last.fm/api/account/create](https://www.last.fm/api/account/create). Vibratunes looks for the
pair in three places and takes the first that has both:

1. `LIMUSIC_LASTFM_API_KEY` and `LIMUSIC_LASTFM_API_SECRET` in the environment.
2. A `lastfm.keys` file in the app's config directory, holding the same two names, one per
   line. That is `~/.config/com.vibratunes.app/lastfm.keys` on Linux,
   `~/Library/Application Support/com.vibratunes.app/lastfm.keys` on macOS, and
   `%APPDATA%\com.vibratunes.app\lastfm.keys` on Windows.
3. `src-tauri/lastfm.keys` at build time, which is how official release builds carry them.

Building from source? Either write the file in `src-tauri/` before building, and the values
are compiled in, or skip the rebuild by putting the same file in the config directory
afterwards. Without any of them everything else still builds and runs, and the Last.fm
button says where it looked for the file. The values are read at startup, so a file added while
the app is open is picked up on the next launch. Distribution packages should ship the
generic binary and let each user supply the file or the variables.

---

## Lyrics

Open the panel with the microphone button in the player bar, next to the queue
button. It takes the same side of the window as the queue, so opening one closes
the other.

Nine sources are asked in order: [Limusic Lyrics](https://limusic.app/lyrics/), Unison,
LyricsPlus, [Lrc.Red](https://lrc.red), [LRCLIB](https://lrclib.net), YouTube Music's own lyrics,
then Netease, QQ Music and Kugou. Synced lyrics from any of them beat plain
text from one higher up, and plain text is the fallback when nobody has a
synced version. Matching is keyed on the track's exact length, because popular
songs exist as several cuts and the wrong one drifts a few seconds out. Results
are cached locally, so replaying a track is instant.

The first four have per-word timings, which is what lets a line highlight word
by word as it's sung. Reorder the sources or switch any of them off in
**Settings ▸ Playback ▸ Lyrics sources**, and turn on **Prefer word-by-word
lyrics** there to have word timings win over line timings from a source above.
To pick another source for one song, click the source name under the lyrics.
Netease additionally supplies translations, shown under each line where it has
them.

Note that YouTube Music's lyrics are licensed per region and are missing
entirely in some countries. Where that's the case, the other sources do all the
work.

### Limusic Lyrics and the lyric editor

[Limusic Lyrics](https://limusic.app/lyrics/) is the project's own lyrics service, filed by video, so a lyric
is timed to the exact upload you're playing. It is filled by the people who use
the app.

To add a song, click the source name under its lyrics and pick **Sync these
lyrics**, or use **Settings ▸ Contributing ▸ Open the lyric editor**. Start from
the lyrics another source already found, paste the text (pasted LRC or TTML
keeps its timings), or open a TTML or LRC file. Then the song plays one line at
a time, on a loop and slowed down if you like, and you tap a key as each word
starts. Duets get a singer per line, each singer can be given a name that shows
above their part, and background vocals can be marked word by word. A preview
shows the result at full speed before you send it.

No account is needed: your first lyric makes an anonymous one. Link Discord or
GitHub in **Settings ▸ Contributing** to put your name on your lyrics. Depending
on the account, a lyric goes live at once or after a reviewer approves it.
Everyone can vote on a lyric or report it from the source picker, and the
lyrics credit their authors under the last line. Contributors earn points on
the [leaderboard](https://limusic.app/lyrics/).

---

## Karaoke

Karaoke uses AI models from [Ultimate Vocal Remover](https://github.com/Anjok07/ultimatevocalremovergui) to separate vocals in real-time completely on your device. No audio is ever sent to external servers.

- Toggle the microphone / karaoke switch under the lyrics view.
- Choose between Light, Balanced, or Best models under **Settings ▸ Playback ▸ Karaoke**.
- Hardware acceleration options:
  - **Windows**: DirectML (GPU)
  - **Linux**: Vulkan (Intel, AMD, NVIDIA)
  - **macOS**: CoreML on Apple Silicon

---

## Credits & Acknowledgements

Vibratunes is a fork of and builds upon the incredible work of:
- [Limusic](https://github.com/SimoHypers/limusic) by **SimoHypers** and contributors.
- [Metrolist](https://github.com/mostafaalagamy/Metrolist) by **Mostafa Alagamy**.
- [Ultimate Vocal Remover](https://github.com/Anjok07/ultimatevocalremovergui) by **Anjok07** & **aufr33**.

---

## Disclaimer

This project is an independent client and is not affiliated with, authorized, maintained, or endorsed by YouTube, Google LLC, or any of their affiliates.

---

## License

[GPL-3.0](LICENSE)
