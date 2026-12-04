const root = document.documentElement;
const app = document.getElementById("app");

/* ── 键盘：88 键，行高 8.6px ────────────────────────────────────────── */

function buildKeyboard() {
  const host = document.getElementById("keyboard");
  const blackPcs = new Set([1, 3, 6, 8, 10]);
  for (let key = 21; key <= 108; key++) {
    const pc = key % 12;
    const el = document.createElement("div");
    el.className = "piano-key" + (blackPcs.has(pc) ? " black" : "");
    const isC = pc === 0;
    el.textContent = isC ? `C${Math.floor(key / 12) - 1}` : "";
    host.appendChild(el);
  }
}

/* ── 音符 ───────────────────────────────────────────────────────────── */

const notes = [];
// 黑乐谱观感：窄音符密集分布，少量和弦。
for (let i = 0; i < 180; i++) {
  const left = (i * 0.61 + (i % 11) * 0.17 + (i % 5) * 0.09) % 99;
  const top = 4 + ((i * 37 + (i % 13) * 5) % 90);
  const width = 0.24 + ((i * 7) % 9) * 0.075;
  notes.push([left, top, width]);
  if (i % 17 === 0) {
    notes.push([left, Math.min(94, top + 5), width * 0.8]);
    notes.push([left, Math.max(3, top - 4), width * 0.9]);
  }
}

function buildNotes() {
  const host = document.getElementById("notes");
  notes.forEach(([left, top, width], i) => {
    const el = document.createElement("div");
    el.className = "note";
    el.dataset.index = String(i);
    el.style.left = `${left}%`;
    el.style.top = `${top}%`;
    el.style.width = `${width}%`;
    el.addEventListener("click", (event) => {
      event.stopPropagation();
      selectNote(i);
    });
    host.appendChild(el);
  });
}

/* ── 力度 marker：4px 圆点 + gate 横线 ─────────────────────────────── */

const markerSets = [];

function buildVelocity(plotId, seed, selectedIndex) {
  const host = document.getElementById(plotId);
  const markers = [];
  const count = 56;
  for (let i = 0; i < count; i++) {
    const x = 0.8 + (i * 98) / count;
    const y = 55 + Math.sin(i * 0.5 + seed) * 20 + Math.cos(i * 0.19 + seed) * 7;
    const w = 1.4 + ((i * 5 + seed) % 9) * 0.35;
    markers.push({ x, y, w, velocity: Math.round(127 - y * 1.05) });
  }
  markers.forEach((m, i) => {
    const el = document.createElement("span");
    el.className = "vmarker";
    el.dataset.index = String(i);
    el.dataset.plot = plotId;
    el.style.setProperty("--x", `${m.x}%`);
    el.style.setProperty("--y", `${m.y}%`);
    el.style.setProperty("--w", `${m.w}%`);
    el.addEventListener("click", (event) => {
      event.stopPropagation();
      selectMarker(plotId, i);
    });
    host.appendChild(el);
  });
  markerSets.push({ plotId, markers, selected: selectedIndex });
  selectMarker(plotId, selectedIndex, false);
}

function selectMarker(plotId, index, updateNote = true) {
  const set = markerSets.find((s) => s.plotId === plotId);
  if (!set) return;
  set.selected = index;
  document
    .querySelectorAll(`.vmarker[data-plot="${plotId}"]`)
    .forEach((el) => el.classList.toggle("selected", Number(el.dataset.index) === index));
  if (updateNote) {
    const noteIndex = index % notes.length;
    selectNote(noteIndex, false);
  }
}

function selectNote(index, updateMarker = true) {
  document.querySelectorAll(".note.selected").forEach((el) => {
    el.classList.remove("selected");
  });
  const note = document.querySelector(`.note[data-index="${index}"]`);
  if (note) note.classList.add("selected");
  if (updateMarker && markerSets.length > 0) {
    selectMarker(markerSets[0].plotId, index % markerSets[0].markers.length, false);
  }
}

/* ── 设计参数 ───────────────────────────────────────────────────────── */

const state = {
  theme: "light",
  islands: false,
  gap: 4,
  radius: 6,
};

function apply() {
  root.dataset.theme = state.theme;
  root.style.setProperty("--gap", `${state.gap}px`);
  root.style.setProperty("--radius", `${state.radius}px`);
  app.classList.toggle("islands", state.islands);
  document.getElementById("gapValue").textContent = `${state.gap}px`;
  document.getElementById("radiusValue").textContent = `${state.radius}px`;
}

document.getElementById("themeSelect").addEventListener("change", (e) => {
  state.theme = e.target.value;
  apply();
});

document.getElementById("islandsToggle").addEventListener("change", (e) => {
  state.islands = e.target.checked;
  apply();
});

document.getElementById("gapRange").addEventListener("input", (e) => {
  state.gap = Number(e.target.value);
  apply();
});

document.getElementById("radiusRange").addEventListener("input", (e) => {
  state.radius = Number(e.target.value);
  apply();
});

const designPanel = document.getElementById("designPanel");
const designOpen = document.getElementById("designOpen");
document.getElementById("designClose").addEventListener("click", () => {
  designPanel.classList.add("closed");
  designOpen.style.display = "block";
});
designOpen.addEventListener("click", () => {
  designPanel.classList.remove("closed");
  designOpen.style.display = "none";
});

/* ── 工具栏 / Mode Bar 选中 ─────────────────────────────────────────── */

document.querySelectorAll(".tool").forEach((tool) => {
  tool.addEventListener("click", () => {
    document.querySelectorAll(".tool.selected").forEach((el) => {
      el.classList.remove("selected");
    });
    tool.classList.add("selected");
  });
});

document.querySelectorAll(".mode").forEach((mode) => {
  mode.addEventListener("click", () => {
    document.querySelectorAll(".mode.active").forEach((el) => {
      el.classList.remove("active");
    });
    mode.classList.add("active");
  });
});

document.querySelectorAll(".am-close").forEach((close) => {
  close.addEventListener("click", () => {
    close.closest(".am").style.display = "none";
  });
});

document.getElementById("roll").addEventListener("click", () => {
  document.querySelectorAll(".note.selected").forEach((el) => {
    el.classList.remove("selected");
  });
});

buildKeyboard();
buildNotes();
buildVelocity("amPlot1", 0.2, 13);
buildVelocity("amPlot2", 1.4, 9);
apply();
