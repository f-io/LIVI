(function () {
  const params = new URLSearchParams(window.location.search);
  const wsUrl = params.get("ws") || "ws://127.0.0.1:18471/ws/map";

  const state = {
    dark: true,
    layer: "vector",
    follow: true,
    pitch: 55,
    gps: { lat: 40.015, lon: -105.2705, headingDeg: 0, speedMs: 0 },
    activeRoute: null,
    pmtilesFiles: [],
    map: null,
    marker: null,
    destMarker: null,
    ws: null,
  };

  function setStatus(text, showFallback) {
    const el = document.getElementById("hud-status");
    const box = document.getElementById("hud-fallback");
    if (el) el.textContent = text;
    if (box) box.classList.toggle("hidden", !showFallback);
  }

  function buildStyle() {
    const dark = state.dark;
    const bg = dark ? "#08080b" : "#eaedf2";

    if (state.layer === "satellite") {
      return {
        version: 8,
        sources: {
          sat: {
            type: "raster",
            tiles: [
              "https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer/tile/{z}/{y}/{x}",
            ],
            tileSize: 256,
            maxzoom: 19,
          },
        },
        layers: [
          { id: "bg", type: "background", paint: { "background-color": bg } },
          { id: "sat-layer", type: "raster", source: "sat" },
        ],
      };
    }

    if (state.layer === "topo") {
      return {
        version: 8,
        sources: {
          topo: {
            type: "raster",
            tiles: ["https://tile.opentopomap.org/{z}/{x}/{y}.png"],
            tileSize: 256,
            maxzoom: 17,
          },
        },
        layers: [
          { id: "bg", type: "background", paint: { "background-color": bg } },
          { id: "topo-layer", type: "raster", source: "topo" },
        ],
      };
    }

    if (state.pmtilesFiles.length > 0 && window.pmtiles && window.maplibregl) {
      const archiveUrl = `${window.location.origin}/tiles/${encodeURIComponent(state.pmtilesFiles[0])}`;
      return {
        version: 8,
        sources: {
          protomaps: {
            type: "vector",
            url: `pmtiles://${archiveUrl}`,
          },
        },
        layers: [
          { id: "bg", type: "background", paint: { "background-color": bg } },
          {
            id: "water",
            type: "fill",
            source: "protomaps",
            "source-layer": "water",
            paint: { "fill-color": dark ? "#0e1a28" : "#bdd5eb" },
          },
          {
            id: "landuse",
            type: "fill",
            source: "protomaps",
            "source-layer": "landuse",
            paint: { "fill-color": dark ? "#12151d" : "#dde3eb", "fill-opacity": 0.55 },
          },
          {
            id: "roads",
            type: "line",
            source: "protomaps",
            "source-layer": "roads",
            paint: {
              "line-color": dark ? "#383e4f" : "#9aa3b2",
              "line-width": ["interpolate", ["linear"], ["zoom"], 8, 0.8, 15, 3.2],
            },
          },
          {
            id: "buildings-3d",
            type: "fill-extrusion",
            source: "protomaps",
            "source-layer": "buildings",
            minzoom: 14,
            paint: {
              "fill-extrusion-color": dark ? "#1b1d28" : "#cfd6e0",
              "fill-extrusion-height": ["coalesce", ["get", "height"], 10],
              "fill-extrusion-opacity": 0.72,
            },
          },
        ],
      };
    }

    const tileUrl = dark
      ? "https://basemaps.cartocdn.com/dark_all/{z}/{x}/{y}@2x.png"
      : "https://basemaps.cartocdn.com/light_all/{z}/{x}/{y}@2x.png";

    return {
      version: 8,
      sources: {
        carto: {
          type: "raster",
          tiles: [tileUrl],
          tileSize: 256,
          maxzoom: 20,
        },
      },
      layers: [
        { id: "bg", type: "background", paint: { "background-color": bg } },
        { id: "carto-layer", type: "raster", source: "carto" },
      ],
    };
  }

  function applyRouteOverlay() {
    const map = state.map;
    if (!map || !map.isStyleLoaded()) return;

    const coords = state.activeRoute && Array.isArray(state.activeRoute.coordinates)
      ? state.activeRoute.coordinates
      : [];

    const data = {
      type: "FeatureCollection",
      features:
        coords.length >= 2
          ? [
              {
                type: "Feature",
                geometry: { type: "LineString", coordinates: coords },
                properties: {},
              },
            ]
          : [],
    };

    const routeColor = state.dark ? "#5ba4e5" : "#2563eb";
    const glowColor = state.dark ? "rgba(91, 164, 229, 0.28)" : "rgba(37, 99, 235, 0.24)";

    if (map.getSource("gx-route")) {
      map.getSource("gx-route").setData(data);
    } else {
      map.addSource("gx-route", { type: "geojson", data });
      map.addLayer({
        id: "gx-route-glow",
        type: "line",
        source: "gx-route",
        layout: { "line-join": "round", "line-cap": "round" },
        paint: { "line-color": glowColor, "line-width": 14 },
      });
      map.addLayer({
        id: "gx-route-line",
        type: "line",
        source: "gx-route",
        layout: { "line-join": "round", "line-cap": "round" },
        paint: { "line-color": routeColor, "line-width": 5 },
      });
    }

    if (state.destMarker) {
      state.destMarker.remove();
      state.destMarker = null;
    }
    if (coords.length >= 2 && window.maplibregl) {
      const dest = coords[coords.length - 1];
      state.destMarker = new maplibregl.Marker({ color: "#c8a97e" })
        .setLngLat(dest)
        .addTo(map);
    }
  }

  function updateThemeBody() {
    document.body.classList.toggle("theme-dark", state.dark);
    document.body.classList.toggle("theme-light", !state.dark);
  }

  function refreshStyle() {
    updateThemeBody();
    if (!state.map) return;
    state.map.setStyle(buildStyle());
    state.map.once("styledata", applyRouteOverlay);
  }

  function updatePuck() {
    if (!state.map || !window.maplibregl) return;
    const lngLat = [state.gps.lon, state.gps.lat];
    if (!state.marker) {
      const el = document.createElement("div");
      el.className = "gx-puck";
      state.marker = new maplibregl.Marker({ element: el, rotationAlignment: "map" })
        .setLngLat(lngLat)
        .addTo(state.map);
    } else {
      state.marker.setLngLat(lngLat);
    }
    if (typeof state.marker.setRotation === "function") {
      state.marker.setRotation(state.gps.headingDeg || 0);
    }
    if (state.follow) {
      state.map.easeTo({
        center: lngLat,
        bearing: state.gps.headingDeg || 0,
        pitch: state.pitch,
        duration: 450,
      });
    }
  }

  function sendWs(msg) {
    if (state.ws && state.ws.readyState === WebSocket.OPEN) {
      state.ws.send(JSON.stringify(msg));
    }
  }

  function emitCameraState() {
    if (!state.map) return;
    sendWs({
      type: "cameraState",
      zoom: Number(state.map.getZoom().toFixed(2)),
      pitch: Number(state.map.getPitch().toFixed(1)),
      bearing: Number(state.map.getBearing().toFixed(1)),
      follow: state.follow,
    });
  }

  function handleCommand(msg) {
    if (!msg || !msg.type) return;
    switch (msg.type) {
      case "setTheme":
        state.dark = Boolean(msg.dark);
        refreshStyle();
        break;
      case "setLayer":
        state.layer = msg.layer || "vector";
        refreshStyle();
        break;
      case "setFollow":
        state.follow = Boolean(msg.follow);
        if (typeof msg.pitch === "number") state.pitch = msg.pitch;
        if (state.map) {
          state.map.easeTo({
            pitch: state.pitch,
            bearing: state.follow ? (state.gps.headingDeg || 0) : state.map.getBearing(),
            duration: 350,
          });
        }
        emitCameraState();
        break;
      case "zoom":
        if (state.map && typeof msg.delta === "number") {
          state.map.zoomTo(state.map.getZoom() + msg.delta, { duration: 240 });
        }
        break;
      case "recenter":
        state.follow = true;
        updatePuck();
        emitCameraState();
        break;
      case "gpsUpdate":
        state.gps = msg;
        updatePuck();
        break;
      case "setRoute":
        state.activeRoute = msg.route || null;
        applyRouteOverlay();
        break;
    }
  }

  function connectWs() {
    const ws = new WebSocket(wsUrl);
    state.ws = ws;
    ws.onopen = function () {
      sendWs({
        type: "ready",
        hasPmtiles: state.pmtilesFiles.length > 0,
        activeLayer: state.layer,
      });
    };
    ws.onmessage = function (ev) {
      try {
        handleCommand(JSON.parse(ev.data));
      } catch (_err) {}
    };
    ws.onclose = function () {
      setTimeout(connectWs, 2000);
    };
    ws.onerror = function () {
      try {
        ws.close();
      } catch (_err) {}
    };
  }

  async function init() {
    try {
      const resp = await fetch("/api/status");
      if (resp.ok) {
        const status = await resp.json();
        state.dark = Boolean(status.dark);
        state.layer = status.layer || "vector";
        state.pmtilesFiles = Array.isArray(status.pmtilesFiles) ? status.pmtilesFiles : [];
        if (status.gps) state.gps = status.gps;
        if (status.activeRoute) state.activeRoute = status.activeRoute;
      }
    } catch (_err) {}

    updateThemeBody();

    if (!window.maplibregl) {
      setStatus("MapLibre script unavailable (offline without vendored maplibre-gl.js)", true);
      connectWs();
      return;
    }

    if (window.pmtiles && typeof maplibregl.addProtocol === "function") {
      const protocol = new pmtiles.Protocol();
      maplibregl.addProtocol("pmtiles", protocol.tile);
    }

    state.map = new maplibregl.Map({
      container: "map",
      style: buildStyle(),
      center: [state.gps.lon, state.gps.lat],
      zoom: 15.2,
      pitch: state.pitch,
      bearing: state.gps.headingDeg || 0,
      attributionControl: false,
    });

    state.map.on("load", function () {
      setStatus("", false);
      applyRouteOverlay();
      updatePuck();
      emitCameraState();
    });

    state.map.on("dragstart", function () {
      state.follow = false;
      emitCameraState();
    });

    state.map.on("moveend", emitCameraState);
    connectWs();
  }

  init();
})();
