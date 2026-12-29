/* Library browser. The grid builds DOM nodes for the visible range only. */
(function () {
  var TOKEN = document.querySelector('meta[name="albumen-token"]').getAttribute("content");
  var PAGE = 200;
  var MAX_CELLS = 400;
  var MEDIA = [
    ["videos", "Videos"],
    ["panoramas", "Panoramas"],
    ["slomo", "Slo-mo"],
    ["live_photos", "Live Photos"],
    ["spatial", "Spatial"],
    ["spatial_3d", "3D & Spatial"],
    ["raw", "RAW"],
    ["screenshots", "Screenshots"],
    ["animated", "Animated"]
  ];
  var VIDEO_EXT = ["mov", "mp4", "m4v", "avi", "mkv", "webm", "wmv", "3gp", "mts", "m2ts", "insv"];

  var scroller = document.getElementById("scroller");
  var spacer = document.getElementById("spacer");
  var windowEl = document.getElementById("window");
  var titleEl = document.getElementById("title");
  var statusEl = document.getElementById("status-line");
  var emptyEl = document.getElementById("empty");
  var picker = document.getElementById("picker");
  var placeMap = document.getElementById("place-map");
  var detail = document.getElementById("detail");
  var backButton = document.getElementById("back");
  var generation = 0;
  var pages = new Map();
  var inflight = new Map();
  var scheduled = false;
  var polling = false;

  var state = {
    screen: "photos",
    title: "Photos",
    back: "",
    query: "scope=all",
    local: null,
    total: 0,
    rows: false,
    marks: {},
    current: null,
    infoOpen: false
  };

  function visibleRange(total, cols, rowH, scrollTop, viewHeight) {
    if (total <= 0 || cols <= 0 || rowH <= 0) {
      return { start: 0, end: 0, height: 0, offset: 0 };
    }
    var firstRow = Math.max(0, Math.floor(scrollTop / rowH) - 1);
    var visRows = Math.ceil(viewHeight / rowH) + 3;
    var start = firstRow * cols;
    var end = Math.min(total, (firstRow + visRows) * cols);
    if (end - start > MAX_CELLS) end = start + MAX_CELLS;
    var rows = Math.ceil(total / cols);
    return { start: start, end: end, height: rows * rowH, offset: firstRow * rowH };
  }

  function el(tag, className, text) {
    var node = document.createElement(tag);
    if (className) node.className = className;
    if (text != null) node.textContent = text;
    return node;
  }

  function baseName(path) {
    var parts = String(path || "").split(/[/\\]/);
    return parts[parts.length - 1] || path;
  }

  function kindFromName(name) {
    var ext = String(name || "").split(".").pop().toLowerCase();
    return VIDEO_EXT.indexOf(ext) >= 0 ? "video" : "photo";
  }

  function isVideo(item) {
    if (!item) return false;
    if (item.kind === "video") return true;
    return kindFromName(item.name || item.path) === "video";
  }

  function authHeaders(extra) {
    var headers = { Authorization: "Bearer " + TOKEN };
    if (extra) {
      Object.keys(extra).forEach(function (key) { headers[key] = extra[key]; });
    }
    return headers;
  }

  function api(path, options) {
    options = options || {};
    return fetch(path, {
      method: options.method || "GET",
      headers: authHeaders(options.headers),
      body: options.body
    }).then(function (response) {
      return response.text().then(function (text) {
        var data = {};
        if (text) {
          try { data = JSON.parse(text); } catch (err) { data = { error: text }; }
        }
        if (!response.ok) {
          var error = new Error((data && data.error) || "The library could not answer");
          error.status = response.status;
          throw error;
        }
        return data;
      });
    });
  }

  function sleep(ms) {
    return new Promise(function (resolve) { setTimeout(resolve, ms); });
  }

  function setStatus(text) {
    statusEl.textContent = text || "";
  }

  function photoLine(count) {
    var n = count || 0;
    return n === 1 ? "1 photo" : n + " photos";
  }

  function mediaUrl(path) {
    return "/v1/media?path=" + encodeURIComponent(path) + "&access_token=" + encodeURIComponent(TOKEN);
  }

  function thumbUrl(path) {
    return "/v1/thumb?path=" + encodeURIComponent(path) + "&access_token=" + encodeURIComponent(TOKEN);
  }

  function markNav(name) {
    document.querySelectorAll("[data-nav]").forEach(function (button) {
      button.classList.toggle("on", button.getAttribute("data-nav") === name);
    });
    document.querySelectorAll("#media-list button, #album-list button").forEach(function (button) {
      button.classList.remove("on");
    });
  }

  function showChrome(which) {
    picker.hidden = which !== "picker";
    placeMap.hidden = which !== "places";
    scroller.hidden = which === "picker";
    if (which !== "detail") detail.hidden = true;
  }

  function resetGrid() {
    generation += 1;
    pages = new Map();
    inflight = new Map();
    scroller.scrollTop = 0;
  }

  function openRemote(opts) {
    state.screen = "grid";
    state.title = opts.title;
    state.back = opts.back || "";
    state.query = opts.query;
    state.local = null;
    state.total = opts.total || 0;
    state.rows = false;
    state.current = null;
    titleEl.textContent = opts.title;
    document.title = opts.title + " — Albumen";
    backButton.hidden = !opts.back;
    backButton.textContent = opts.back || "Back";
    emptyEl.hidden = true;
    showChrome("grid");
    resetGrid();
    draw();
  }

  function openLocal(opts) {
    state.screen = "grid";
    state.title = opts.title;
    state.back = opts.back || "";
    state.query = "";
    state.local = opts.items || [];
    state.total = state.local.length;
    state.rows = false;
    titleEl.textContent = opts.title;
    document.title = opts.title + " — Albumen";
    backButton.hidden = !opts.back;
    backButton.textContent = opts.back || "Back";
    showChrome("grid");
    resetGrid();
    draw();
  }

  function openRows(opts) {
    state.screen = "rows";
    state.title = opts.title;
    state.back = "";
    state.query = "";
    state.local = opts.items || [];
    state.total = state.local.length;
    state.rows = true;
    titleEl.textContent = opts.title;
    document.title = opts.title + " — Albumen";
    backButton.hidden = true;
    showChrome(opts.map ? "places" : "grid");
    resetGrid();
    draw();
    if (opts.map) drawMap(opts.items);
  }

  function metrics() {
    if (state.rows) return { cols: 1, cell: 68, gap: 8 };
    var width = scroller.clientWidth || 800;
    var cell = 128;
    var gap = 4;
    var cols = Math.max(1, Math.floor((width + gap) / (cell + gap)));
    return { cols: cols, cell: cell, gap: gap };
  }

  function itemAt(index) {
    if (state.local) return state.local[index] || null;
    var cursor = Math.floor(index / PAGE) * PAGE;
    var page = pages.get(cursor);
    if (!page) return null;
    return page[index - cursor] || null;
  }

  function loadPage(cursor) {
    if (state.local || pages.has(cursor) || inflight.has(cursor)) return;
    var gen = generation;
    inflight.set(cursor, true);
    api("/v1/photos?" + state.query + "&cursor=" + cursor + "&limit=" + PAGE).then(function (data) {
      if (gen !== generation) return;
      pages.set(cursor, data.photos || []);
      if (typeof data.count === "number") state.total = data.count;
      inflight.delete(cursor);
      draw();
    }).catch(function (err) {
      if (gen !== generation) return;
      inflight.delete(cursor);
      setStatus(err.message);
    });
  }

  function fillPhoto(cell, item) {
    var img = el("img");
    img.alt = "";
    img.draggable = false;
    img.src = thumbUrl(item.path);
    img.addEventListener("error", function () { img.remove(); });
    cell.appendChild(img);
    cell.appendChild(el("span", "name", item.name || baseName(item.path)));
    if (isVideo(item)) cell.appendChild(el("span", "badge", "Video"));
    var mark = state.marks[item.path];
    if (mark && (mark.favorite || mark.flagged)) {
      var text = (mark.favorite ? "♥" : "") + (mark.flagged ? "⚑" : "");
      cell.appendChild(el("span", "mark", text));
    }
    cell.addEventListener("click", function () { openDetail(item); });
  }

  function fillRow(cell, item) {
    if (item.cover) {
      var img = el("img");
      img.alt = "";
      img.src = thumbUrl(item.cover);
      img.addEventListener("error", function () { img.remove(); });
      cell.appendChild(img);
    }
    var text = el("span", "name", item.title || item.name || "Untitled");
    cell.appendChild(text);
    var meta = item.meta || "";
    if (meta) cell.appendChild(el("span", "meta", meta));
    cell.addEventListener("click", function () {
      if (item.kind === "event") {
        openRemote({
          title: item.title,
          query: "event=" + encodeURIComponent(item.id),
          total: item.count,
          back: "Events"
        });
        return;
      }
      if (item.kind === "person") {
        openLocal({
          title: item.title,
          items: (item.paths || []).map(pathItem),
          back: "People & Pets"
        });
        return;
      }
      if (item.kind === "place") {
        openLocal({
          title: item.title,
          items: (item.paths || []).map(pathItem),
          back: "Places"
        });
      }
    });
  }

  function pathItem(path) {
    var name = baseName(path);
    return { path: path, name: name, kind: kindFromName(name) };
  }

  function draw() {
    var box = metrics();
    windowEl.style.setProperty("--cols", String(box.cols));
    windowEl.style.setProperty("--cell", box.cell + "px");
    windowEl.style.setProperty("--gap", box.gap + "px");
    windowEl.classList.toggle("rows", state.rows);
    var range = visibleRange(state.total, box.cols, box.cell + box.gap, scroller.scrollTop, scroller.clientHeight || 600);
    spacer.style.height = range.height + "px";
    windowEl.style.transform = "translateY(" + range.offset + "px)";
    windowEl.replaceChildren();
    if (!state.local) {
      var first = Math.floor(range.start / PAGE) * PAGE;
      var last = Math.floor(Math.max(range.start, range.end - 1) / PAGE) * PAGE;
      for (var cursor = first; cursor <= last; cursor += PAGE) loadPage(cursor);
    }
    for (var i = range.start; i < range.end; i++) {
      var item = itemAt(i);
      var cell = el("button", "cell");
      cell.type = "button";
      if (!item) cell.classList.add("pending");
      else if (state.rows) fillRow(cell, item);
      else fillPhoto(cell, item);
      windowEl.appendChild(cell);
    }
    var waiting = state.total === 0;
    emptyEl.hidden = !waiting || picker.hidden === false;
    if (waiting) {
      emptyEl.textContent = statusEl.textContent && statusEl.textContent.indexOf("Looking") === 0
        ? "Looking through the folder…"
        : "Nothing in this view yet.";
    }
  }

  function drawMap(items) {
    var canvas = placeMap;
    var width = canvas.parentElement.clientWidth - 24;
    canvas.width = Math.max(320, width);
    canvas.height = 220;
    var ctx = canvas.getContext("2d");
    ctx.fillStyle = "#101216";
    ctx.fillRect(0, 0, canvas.width, canvas.height);
    var points = (items || []).filter(function (item) {
      return typeof item.lat === "number" && typeof item.lon === "number";
    });
    if (!points.length) return;
    var minLat = points[0].lat, maxLat = points[0].lat, minLon = points[0].lon, maxLon = points[0].lon;
    points.forEach(function (item) {
      minLat = Math.min(minLat, item.lat);
      maxLat = Math.max(maxLat, item.lat);
      minLon = Math.min(minLon, item.lon);
      maxLon = Math.max(maxLon, item.lon);
    });
    if (maxLat === minLat) { minLat -= 1; maxLat += 1; }
    if (maxLon === minLon) { minLon -= 1; maxLon += 1; }
    ctx.fillStyle = "#8fb4e8";
    points.forEach(function (item) {
      var x = 16 + ((item.lon - minLon) / (maxLon - minLon)) * (canvas.width - 32);
      var y = 16 + ((maxLat - item.lat) / (maxLat - minLat)) * (canvas.height - 32);
      ctx.beginPath();
      ctx.arc(x, y, 5, 0, Math.PI * 2);
      ctx.fill();
    });
  }

  function currentMark() {
    if (!state.current) return { favorite: false, rating: 0, flagged: false };
    return state.marks[state.current.path] || { favorite: false, rating: 0, flagged: false };
  }

  function renderMarks() {
    var mark = currentMark();
    var fav = document.getElementById("favorite");
    var flag = document.getElementById("flag");
    fav.classList.toggle("on", !!mark.favorite);
    fav.setAttribute("aria-pressed", mark.favorite ? "true" : "false");
    flag.classList.toggle("on", !!mark.flagged);
    flag.setAttribute("aria-pressed", mark.flagged ? "true" : "false");
    document.querySelectorAll("#stars button").forEach(function (button) {
      var value = Number(button.getAttribute("data-star"));
      button.classList.toggle("on", mark.rating >= value && mark.rating > 0);
    });
    if (state.screen === "grid" || state.screen === "rows") draw();
  }

  function setMark(change) {
    if (!state.current) return;
    var path = state.current.path;
    var previous = state.marks[path] || { favorite: false, rating: 0, flagged: false };
    var next = {
      favorite: change.favorite != null ? change.favorite : previous.favorite,
      rating: change.rating != null ? change.rating : previous.rating,
      flagged: change.flagged != null ? change.flagged : previous.flagged
    };
    state.marks[path] = next;
    renderMarks();
    api("/v1/annotations", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(Object.assign({ path: path }, change))
    }).then(function (saved) {
      state.marks[path] = {
        favorite: !!saved.favorite,
        rating: typeof saved.rating === "number" ? saved.rating : 0,
        flagged: !!saved.flagged
      };
      renderMarks();
    }).catch(function (err) {
      state.marks[path] = previous;
      renderMarks();
      setStatus(err.message);
    });
  }

  function openDetail(item) {
    state.current = item;
    state.infoOpen = false;
    detail.hidden = false;
    document.getElementById("detail-name").textContent = item.name || baseName(item.path);
    document.getElementById("info").hidden = true;
    document.getElementById("info").replaceChildren();
    var image = document.getElementById("detail-image");
    var video = document.getElementById("detail-video");
    if (isVideo(item)) {
      image.hidden = true;
      image.removeAttribute("src");
      video.hidden = false;
      video.src = mediaUrl(item.path);
    } else {
      video.hidden = true;
      video.removeAttribute("src");
      image.hidden = false;
      image.alt = item.name || "";
      image.src = mediaUrl(item.path);
    }
    renderMarks();
  }

  function closeDetail() {
    detail.hidden = true;
    state.current = null;
    var video = document.getElementById("detail-video");
    video.removeAttribute("src");
    video.load();
  }

  function showInfo() {
    if (!state.current) return;
    var panel = document.getElementById("info");
    state.infoOpen = !state.infoOpen;
    panel.hidden = !state.infoOpen;
    if (!state.infoOpen) return;
    panel.replaceChildren();
    panel.appendChild(el("div", "key", "Reading metadata…"));
    api("/v1/sidecars?path=" + encodeURIComponent(state.current.path)).then(function (data) {
      panel.replaceChildren();
      addInfo(panel, "Caption", data.caption || "No caption is stored beside this photo.", true);
      var keywords = Array.isArray(data.keywords) ? data.keywords.join(", ") : "";
      addInfo(panel, "Keywords", keywords || "No keywords are stored beside this photo.", true);
      if (data.rating != null) addInfo(panel, "Sidecar rating", String(data.rating), true);
      if (data.gps && data.gps.lat != null) {
        addInfo(panel, "Location", data.gps.lat + ", " + data.gps.lon, true);
      }
      addInfo(panel, "SHA-256", data.sha256 || "", false);
      var sidecars = data.sidecars || [];
      if (!sidecars.length) {
        addInfo(panel, "Sidecars", "No sidecar is attached.", true);
      }
      sidecars.forEach(function (item) {
        addInfo(panel, item.filename || "Sidecar", item.sha256 || "", false);
      });
    }).catch(function (err) {
      panel.replaceChildren();
      addInfo(panel, "Info", err.message, true);
    });
  }

  function addInfo(panel, key, value, prose) {
    panel.appendChild(el("div", "key", key));
    panel.appendChild(el("div", prose ? "val prose" : "val", value));
  }

  function loadMarks() {
    return api("/v1/annotations").then(function (data) {
      var items = (data && data.items) || {};
      var marks = {};
      Object.keys(items).forEach(function (path) {
        var row = items[path] || {};
        marks[path] = {
          favorite: !!row.favorite,
          rating: typeof row.rating === "number" ? row.rating : 0,
          flagged: !!row.flagged
        };
      });
      state.marks = marks;
    }).catch(function () {});
  }

  function loadMedia(counts) {
    var list = document.getElementById("media-list");
    list.replaceChildren();
    var any = false;
    MEDIA.forEach(function (pair) {
      var count = counts[pair[0]] || 0;
      if (!count) return;
      any = true;
      var button = el("button", "", pair[1] + "  " + count);
      button.type = "button";
      button.addEventListener("click", function () {
        markNav("");
        button.classList.add("on");
        openRemote({ title: pair[1], query: "media_type=" + pair[0], total: count, back: "" });
      });
      list.appendChild(button);
    });
    if (!any) list.appendChild(el("p", "label", "Media types appear as the library is read."));
  }

  function albumButton(album, smart) {
    var button = el("button", "", album.name || "Album");
    button.type = "button";
    button.addEventListener("click", function () {
      markNav("");
      button.classList.add("on");
      if (smart) {
        setStatus("Matching photos…");
        api("/v1/smart-albums/matches?id=" + encodeURIComponent(album.id)).then(function (data) {
          setStatus("");
          openLocal({
            title: album.name || "Smart Album",
            items: (data.matches || []).map(pathItem),
            back: ""
          });
        }).catch(function (err) { setStatus(err.message); });
        return;
      }
      openLocal({
        title: album.name || "Album",
        items: (album.members || []).map(pathItem),
        back: ""
      });
    });
    return button;
  }

  function loadAlbums() {
    return Promise.all([api("/v1/albums"), api("/v1/smart-albums")]).then(function (pair) {
      var list = document.getElementById("album-list");
      list.replaceChildren();
      var albums = (pair[0] && pair[0].albums) || [];
      var user = albums.filter(function (album) { return !album.source || album.source === "user"; });
      var imported = albums.filter(function (album) { return album.source && album.source !== "user"; });
      user.forEach(function (album) { list.appendChild(albumButton(album, false)); });
      var smart = (pair[1] && pair[1].albums) || [];
      if (smart.length) list.appendChild(el("p", "label", "Smart Albums"));
      smart.forEach(function (album) { list.appendChild(albumButton(album, true)); });
      var groups = {};
      imported.forEach(function (album) {
        var source = album.source || "Imported";
        if (!groups[source]) groups[source] = [];
        groups[source].push(album);
      });
      Object.keys(groups).forEach(function (source) {
        var label = source === "takeout" ? "Takeout" : source === "photos-library" ? "Photos Library" : source;
        list.appendChild(el("p", "label", label));
        groups[source].forEach(function (album) { list.appendChild(albumButton(album, false)); });
      });
    }).catch(function () {});
  }

  function showPhotos(info) {
    markNav("photos");
    var total = info && typeof info.photo_count === "number" ? info.photo_count : 0;
    openRemote({ title: "Photos", query: "scope=all", total: total, back: "" });
    if (info && info.scanning) setStatus("Looking through the folder…");
    else setStatus(photoLine(total));
  }

  function showEvents() {
    markNav("events");
    setStatus("Gathering events…");
    api("/v1/events?layout=1").then(function (data) {
      var items = (data.events || []).map(function (event) {
        return {
          kind: "event",
          id: event.id,
          title: event.title || event.day || "Event",
          cover: event.cover,
          count: event.count || 0,
          meta: (event.count || 0) + " · " + (event.day || "")
        };
      });
      setStatus(items.length === 1 ? "1 event" : items.length + " events");
      openRows({ title: "Events", items: items, map: false });
    }).catch(function (err) { setStatus(err.message); });
  }

  function showPlaces() {
    markNav("places");
    setStatus("Gathering places…");
    api("/v1/places").then(function (data) {
      var groups = new Map();
      (data.places || []).forEach(function (place) {
        var name = place.name || (Number(place.latitude).toFixed(2) + ", " + Number(place.longitude).toFixed(2));
        if (!groups.has(name)) {
          groups.set(name, {
            kind: "place",
            title: name,
            lat: place.latitude,
            lon: place.longitude,
            paths: [],
            cover: place.path
          });
        }
        groups.get(name).paths.push(place.path);
      });
      var items = Array.from(groups.values());
      items.forEach(function (item) { item.meta = photoLine(item.paths.length); });
      setStatus(items.length ? photoLine(data.count || items.length) : "Places show up here when a photo has a location.");
      openRows({ title: "Places", items: items, map: true });
    }).catch(function (err) { setStatus(err.message); });
  }

  function showPeople() {
    markNav("people");
    setStatus("Gathering people…");
    api("/v1/people").then(function (data) {
      var items = (data.clusters || []).filter(function (cluster) { return !cluster.hidden; }).map(function (cluster) {
        var name = cluster.name || "Unnamed";
        var members = cluster.members || [];
        return {
          kind: "person",
          title: name,
          cover: cluster.cover_path || members[0],
          paths: members,
          meta: (cluster.kind === "pet" ? "Pet · " : "") + photoLine(members.length)
        };
      });
      setStatus(items.length ? items.length + " people and pets" : "People and pets show up here after Albumen looks through the library.");
      openRows({ title: "People & Pets", items: items, map: false });
    }).catch(function (err) { setStatus(err.message); });
  }

  function showFlagged(favorites) {
    markNav(favorites ? "favorites" : "flagged");
    var paths = Object.keys(state.marks).filter(function (path) {
      var mark = state.marks[path];
      return favorites ? mark.favorite : mark.flagged;
    });
    openLocal({
      title: favorites ? "Favorites" : "Flagged",
      items: paths.map(pathItem),
      back: ""
    });
    setStatus(photoLine(paths.length));
  }

  function navigate(name) {
    closeDetail();
    if (name === "photos") {
      api("/v1/library").then(showPhotos).catch(function (err) { setStatus(err.message); });
      return;
    }
    if (name === "events") return showEvents();
    if (name === "places") return showPlaces();
    if (name === "people") return showPeople();
    if (name === "favorites") return showFlagged(true);
    if (name === "flagged") return showFlagged(false);
  }

  function watchLibrary() {
    if (polling) return;
    polling = true;
    var seen = -1;
    var rounds = 0;
    function tick() {
      rounds += 1;
      api("/v1/library").then(function (info) {
        document.getElementById("library-name").textContent = info.name || "";
        document.getElementById("library-count").textContent = photoLine(info.photo_count);
        if (info.scanning) setStatus("Looking through the folder…");
        else if (state.query === "scope=all" && !state.local && detail.hidden) setStatus(photoLine(info.photo_count));
        if (state.query === "scope=all" && !state.local && info.photo_count !== seen) {
          seen = info.photo_count;
          state.total = info.photo_count;
          pages = new Map();
          draw();
        }
        if (info.scanning || (info.catalog_status === "absent" && rounds < 8)) {
          if (rounds < 120) setTimeout(tick, 1000);
          return;
        }
        api("/v1/media-types").then(loadMedia).catch(function () {});
      }).catch(function () {
        if (rounds < 10) setTimeout(tick, 500);
      });
    }
    tick();
  }

  function bootLibrary() {
    showChrome("grid");
    Promise.all([loadMarks(), loadAlbums(), api("/v1/library"), api("/v1/media-types")]).then(function (results) {
      loadMedia(results[3] || {});
      showPhotos(results[2]);
      watchLibrary();
    }).catch(function (err) {
      setStatus(err.message);
    });
  }

  function boot() {
    api("/browse/status").then(function (status) {
      if (!status.ready) {
        showChrome("picker");
        scroller.hidden = true;
        titleEl.textContent = "Library";
        setStatus("Choose a folder to open.");
        return;
      }
      bootLibrary();
    }).catch(function (err) {
      setStatus(err.message);
    });
  }

  document.querySelectorAll("[data-nav]").forEach(function (button) {
    button.addEventListener("click", function () {
      navigate(button.getAttribute("data-nav"));
    });
  });

  backButton.addEventListener("click", function () {
    closeDetail();
    var label = backButton.textContent;
    if (label === "Events") showEvents();
    else if (label === "Places") showPlaces();
    else if (label === "People & Pets") showPeople();
    else navigate("photos");
  });

  document.getElementById("favorite").addEventListener("click", function () {
    var mark = currentMark();
    setMark({ favorite: !mark.favorite });
  });
  document.getElementById("flag").addEventListener("click", function () {
    var mark = currentMark();
    setMark({ flagged: !mark.flagged });
  });
  var stars = document.getElementById("stars");
  for (var star = 1; star <= 5; star++) {
    var button = el("button", "", "★");
    button.type = "button";
    button.setAttribute("data-star", String(star));
    button.title = String(star);
    button.addEventListener("click", function (event) {
      var value = Number(event.currentTarget.getAttribute("data-star"));
      var mark = currentMark();
      setMark({ rating: mark.rating === value ? 0 : value });
    });
    stars.appendChild(button);
  }
  document.getElementById("info-toggle").addEventListener("click", showInfo);

  document.addEventListener("keydown", function (event) {
    if (detail.hidden || event.target && (event.target.tagName === "INPUT" || event.target.tagName === "TEXTAREA")) return;
    if (event.key === "Escape") closeDetail();
    if (event.key >= "1" && event.key <= "5") setMark({ rating: Number(event.key) });
    if (event.key === "0") setMark({ rating: 0 });
  });

  scroller.addEventListener("scroll", function () {
    if (scheduled) return;
    scheduled = true;
    requestAnimationFrame(function () {
      scheduled = false;
      draw();
    });
  });
  if (window.ResizeObserver) {
    new ResizeObserver(function () { draw(); }).observe(scroller);
  }

  document.getElementById("new-album").addEventListener("submit", function (event) {
    event.preventDefault();
    var input = document.getElementById("album-name");
    var name = input.value.trim();
    if (!name) return;
    api("/v1/albums", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ op: "create", name: name })
    }).then(function () {
      input.value = "";
      return loadAlbums();
    }).catch(function (err) { setStatus(err.message); });
  });

  picker.addEventListener("submit", function (event) {
    event.preventDefault();
    var path = document.getElementById("folder-path").value.trim();
    if (!path) {
      document.getElementById("picker-note").textContent = "Type the folder path.";
      return;
    }
    document.getElementById("picker-note").textContent = "Opening that folder…";
    api("/browse/library", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ path: path })
    }).then(function () {
      var tries = 0;
      function again() {
        tries += 1;
        api("/browse/status").then(function (status) {
          if (status.ready) {
            location.reload();
            return;
          }
          if (tries < 50) setTimeout(again, 100);
        }).catch(function () {
          if (tries < 50) setTimeout(again, 100);
        });
      }
      again();
    }).catch(function (err) {
      document.getElementById("picker-note").textContent = err.message;
    });
  });

  document.getElementById("choose-folder").addEventListener("click", function () {
    api("/browse/pick", { method: "POST" }).then(function (data) {
      if (data.path) document.getElementById("folder-path").value = data.path;
      if (data.message) document.getElementById("picker-note").textContent = data.message;
    }).catch(function (err) {
      document.getElementById("picker-note").textContent = err.message;
    });
  });

  boot();
})();
