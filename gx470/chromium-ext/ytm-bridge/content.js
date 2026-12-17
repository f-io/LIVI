(function () {
  const WS_URL = "ws://127.0.0.1:18471/ws/ytm";
  let ws = null;
  let backoffMs = 1000;
  let lastSearchQuery = "";

  function cleanText(el) {
    return el && el.textContent ? el.textContent.trim() : "";
  }

  function parseClockSeconds(str) {
    const parts = String(str || "").trim().split(":").map(Number);
    if (parts.some(Number.isNaN)) return 0;
    if (parts.length === 2) return parts[0] * 60 + parts[1];
    if (parts.length === 3) return parts[0] * 3600 + parts[1] * 60 + parts[2];
    return 0;
  }

  function formatSeconds(sec) {
    const s = Math.max(0, Math.floor(sec));
    const m = Math.floor(s / 60);
    const r = s % 60;
    return `${m}:${r < 10 ? "0" : ""}${r}`;
  }

  function readNowPlaying() {
    const bar = document.querySelector("ytmusic-player-bar");
    const video = document.querySelector("video");
    const title = cleanText(bar?.querySelector(".title.style-scope.ytmusic-player-bar"));
    const byline = cleanText(bar?.querySelector(".byline.style-scope.ytmusic-player-bar"));
    const parts = byline.split("•").map((s) => s.trim()).filter(Boolean);
    const artist = parts[0] || "";
    const album = parts[1] || "";
    const img = bar?.querySelector("img.image")?.getAttribute("src") || "";
    const ppBtn = bar?.querySelector("#play-pause-button");
    const aria = (ppBtn?.getAttribute("aria-label") || ppBtn?.getAttribute("title") || "").toLowerCase();
    const playing = video ? !video.paused : aria.includes("pause");

    let elapsedSec = video && Number.isFinite(video.currentTime) ? Math.floor(video.currentTime) : 0;
    let durationSec = video && Number.isFinite(video.duration) && video.duration > 0 ? Math.floor(video.duration) : 0;
    if (durationSec === 0) {
      const timeInfo = cleanText(bar?.querySelector(".time-info"));
      const [eStr, dStr] = timeInfo.split("/").map((s) => s.trim());
      if (eStr) elapsedSec = parseClockSeconds(eStr);
      if (dStr) durationSec = parseClockSeconds(dStr);
    }

    return {
      title: title || "YouTube Music",
      artist: artist || "Connected",
      album,
      playlist: "",
      artworkUrl: img,
      playing,
      elapsedSec,
      durationSec,
    };
  }

  function readQueue() {
    const items = [];
    let activeQueueIndex = 0;
    document.querySelectorAll("ytmusic-player-queue-item").forEach((row, idx) => {
      const title = cleanText(row.querySelector(".song-title"));
      const artist = cleanText(row.querySelector(".byline"));
      const duration = cleanText(row.querySelector(".duration"));
      const selected = row.hasAttribute("selected") || row.getAttribute("play-button-state") === "playing";
      if (selected) activeQueueIndex = idx;
      if (title) {
        items.push({
          id: `q-${idx}`,
          title,
          artist: artist || "YouTube Music",
          duration: duration || "0:00",
          durationSec: parseClockSeconds(duration),
        });
      }
    });
    return { items, activeQueueIndex };
  }

  function readPlaylists() {
    const out = [];
    const seen = new Set();
    document.querySelectorAll("ytmusic-two-row-item-renderer, ytmusic-responsive-list-item-renderer").forEach((card, idx) => {
      if (out.length >= 12) return;
      const link = card.querySelector("a[href*='list=']");
      const href = link?.getAttribute("href") || "";
      const m = href.match(/list=([^&]+)/);
      if (!m || seen.has(m[1])) return;
      seen.add(m[1]);
      const title = cleanText(card.querySelector(".title"));
      const subtitle = cleanText(card.querySelector(".subtitle")) || "YouTube Music";
      if (title) {
        out.push({ id: m[1], title, subtitle, trackCount: 0 });
      }
    });
    return out;
  }

  function readSearchResults() {
    const results = [];
    document.querySelectorAll("ytmusic-shelf-renderer ytmusic-responsive-list-item-renderer").forEach((row, idx) => {
      if (results.length >= 16) return;
      const title = cleanText(row.querySelector(".title"));
      const byline = cleanText(row.querySelector(".secondary-flex-columns"));
      const link = row.querySelector("a[href*='watch?v=']")?.getAttribute("href") || `sr-${idx}`;
      if (title) {
        results.push({
          id: link,
          title,
          artist: byline || "YouTube Music",
          duration: formatSeconds(0),
          durationSec: 0,
        });
      }
    });
    return results;
  }

  function emitState(kind) {
    if (!ws || ws.readyState !== WebSocket.OPEN) return;
    const nowPlaying = readNowPlaying();
    const { items, activeQueueIndex } = readQueue();
    const payload = {
      type: kind,
      nowPlaying,
      playlists: readPlaylists(),
      queue: items,
      activeQueueIndex,
    };
    if (lastSearchQuery) {
      payload.searchResults = readSearchResults();
    }
    ws.send(JSON.stringify(payload));
  }

  function handleCommand(cmd) {
    if (!cmd || !cmd.type) return;
    const bar = document.querySelector("ytmusic-player-bar");
    const video = document.querySelector("video");
    switch (cmd.type) {
      case "playPause":
        bar?.querySelector("#play-pause-button")?.click();
        setTimeout(() => emitState("playbackTick"), 150);
        break;
      case "next":
        bar?.querySelector(".next-button")?.click();
        setTimeout(() => emitState("stateSync"), 300);
        break;
      case "prev":
        bar?.querySelector(".previous-button")?.click();
        setTimeout(() => emitState("stateSync"), 300);
        break;
      case "seek":
        if (video && Number.isFinite(video.duration) && video.duration > 0) {
          video.currentTime = Math.max(0, Math.min(1, Number(cmd.fraction || 0))) * video.duration;
          emitState("playbackTick");
        }
        break;
      case "playQueueIndex": {
        const rows = document.querySelectorAll("ytmusic-player-queue-item");
        const row = rows[Number(cmd.index || 0)];
        row?.querySelector("ytmusic-play-button-renderer")?.click();
        setTimeout(() => emitState("stateSync"), 300);
        break;
      }
      case "playPlaylist":
        if (cmd.id) {
          window.location.href = `https://music.youtube.com/playlist?list=${encodeURIComponent(cmd.id)}`;
        }
        break;
      case "search":
        if (cmd.query) {
          lastSearchQuery = cmd.query;
          const input = document.querySelector("ytmusic-search-box input");
          if (input) {
            input.value = cmd.query;
            input.dispatchEvent(new Event("input", { bubbles: true }));
            input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", keyCode: 13, bubbles: true }));
            setTimeout(() => emitState("stateSync"), 900);
          } else {
            window.location.href = `https://music.youtube.com/search?q=${encodeURIComponent(cmd.query)}`;
          }
        }
        break;
      case "playTrack": {
        const rows = document.querySelectorAll("ytmusic-shelf-renderer ytmusic-responsive-list-item-renderer");
        for (const row of rows) {
          const link = row.querySelector("a[href*='watch?v=']")?.getAttribute("href") || "";
          if (link === cmd.id) {
            row.querySelector("ytmusic-play-button-renderer")?.click();
            setTimeout(() => emitState("stateSync"), 400);
            break;
          }
        }
        break;
      }
      case "requestSync":
        emitState("stateSync");
        break;
    }
  }

  function connect() {
    ws = new WebSocket(WS_URL);
    ws.onopen = function () {
      backoffMs = 1000;
      emitState("stateSync");
    };
    ws.onmessage = function (ev) {
      try {
        handleCommand(JSON.parse(ev.data));
      } catch (_err) {}
    };
    ws.onclose = function () {
      setTimeout(connect, backoffMs);
      backoffMs = Math.min(backoffMs * 2, 10000);
    };
    ws.onerror = function () {
      try {
        ws.close();
      } catch (_err) {}
    };
  }

  setInterval(() => emitState("playbackTick"), 1000);
  const observer = new MutationObserver(() => emitState("playbackTick"));
  const bar = document.querySelector("ytmusic-player-bar");
  if (bar) {
    observer.observe(bar, { subtree: true, childList: true, characterData: true });
  }
  connect();
})();
