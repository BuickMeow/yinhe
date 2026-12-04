const root = document.documentElement;
const workspace = document.getElementById("workspace");
const arrangeIsland = document.getElementById("arrangeIsland");
const editIsland = document.getElementById("editIsland");
const amPanel = document.getElementById("amPanel");
const inspector = document.getElementById("inspector");
const modeHint = document.getElementById("modeHint");
const selectionReadout = document.getElementById("selectionReadout");
const amReadout = document.getElementById("amReadout");

const state = {
  theme: "dark",
  gap: 4,
  radius: 6,
  arrangeCollapsed: false,
  editCollapsed: false,
  amVisible: true,
  inspectorVisible: true,
  mode: "arrange",
};

const modeLabels = {
  arrange: "工程走带 · 轨道编排",
  edit: "钢琴卷帘 · 001 Kontakt 7",
};

/* ── 假数据 ─────────────────────────────────────────────────────────── */

function buildPianoKeys() {
  const host = document.getElementById("pianoKeys");
  const names = ["C5", "", "D5", "", "E5", "F5", "", "G5", "", "A5", "", "B5"];
  names.forEach((name, i) => {
    const key = document.createElement("div");
    key.className = "piano-key" + (name === "" ? " black" : "");
    key.textContent = name || "·";
    host.appendChild(key);
  });
}

const notes = [
  [4, 18, 3], [9, 32, 2], [14, 44, 5], [21, 27, 4], [28, 50, 3],
  [34, 36, 2], [40, 22, 4], [47, 40, 3], [53, 30, 5], [59, 47, 2],
  [66, 25, 4], [72, 38, 3], [78, 53, 2], [84, 33, 4], [90, 41, 3],
  [6, 62, 2], [18, 68, 4], [31, 58, 3], [45, 72, 2], [57, 64, 5],
  [70, 70, 3], [82, 60, 2], [93, 66, 3],
];

function buildNotes() {
  const roll = document.getElementById("roll");
  notes.forEach(([left, top, width], i) => {
    const note = document.createElement("div");
    note.className = "note";
    note.dataset.index = String(i);
    note.style.left = `${left}%`;
    note.style.top = `${top}%`;
    note.style.width = `${width}%`;
    note.addEventListener("click", (event) => {
      event.stopPropagation();
      selectNote(i);
    });
    roll.appendChild(note);
  });
}

let markers = [];

function buildVelocityMarkers() {
  const host = document.getElementById("amBody");
  const count = 42;
  markers = [];
  for (let i = 0; i < count; i++) {
    const x = 1 + (i * 97) / count;
    const y = 58 + Math.sin(i * 0.55) * 22 + Math.cos(i * 0.18) * 7;
    const w = 2.2 + ((i * 7) % 11) * 0.55;
    markers.push({ x, y, w, velocity: Math.round(127 - y * 1.05) });
  }

  markers.forEach((marker, i) => {
    const el = document.createElement("span");
    el.className = "vmarker";
    el.dataset.index = String(i);
    el.style.setProperty("--x", `${marker.x}%`);
    el.style.setProperty("--y", `${marker.y}%`);
    el.style.setProperty("--w", `${marker.w}%`);
    el.addEventListener("mouseenter", () => {
      amReadout.textContent = `力度 ${marker.velocity} · 第 ${i + 1} 个`;
    });
    el.addEventListener("mouseleave", () => {
      amReadout.textContent = "悬停查看";
    });
    el.addEventListener("click", (event) => {
      event.stopPropagation();
      selectMarker(i);
    });
    host.appendChild(el);
  });

  // 默认选中一个，演示“选中置顶”。
  selectMarker(12, false);
}

function selectMarker(index, updateNote = true) {
  document.querySelectorAll(".vmarker.selected").forEach((el) => {
    el.classList.remove("selected");
  });
  const marker = document.querySelector(`.vmarker[data-index="${index}"]`);
  if (marker) marker.classList.add("selected");
  const data = markers[index];
  if (data) {
    amReadout.textContent = `力度 ${data.velocity} · 已选中`;
    selectionReadout.textContent = "1 个力度 marker";
  }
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
  selectionReadout.textContent = `音符 #${index + 1}`;
  if (updateMarker) {
    selectMarker(index % markers.length, false);
  }
}

/* ── 状态应用 ───────────────────────────────────────────────────────── */

function apply() {
  root.dataset.theme = state.theme;
  root.style.setProperty("--gap", `${state.gap}px`);
  root.style.setProperty("--radius", `${state.radius}px`);

  arrangeIsland.classList.toggle("collapsed", state.arrangeCollapsed);
  editIsland.classList.toggle("collapsed", state.editCollapsed);
  amPanel.classList.toggle("collapsed", !state.amVisible);
  workspace.classList.toggle("no-am", !state.amVisible);
  workspace.classList.toggle("no-inspector", !state.inspectorVisible);

  document.querySelectorAll(".mode-tab").forEach((tab) => {
    tab.classList.toggle("active", tab.dataset.mode === state.mode);
    const key = tab.dataset.mode;
    tab.classList.toggle(
      "collapsed",
      key === "arrange" ? state.arrangeCollapsed : state.editCollapsed,
    );
  });

  modeHint.textContent = modeLabels[state.mode] || "";

  document.getElementById("gapValue").textContent = `${state.gap}px`;
  document.getElementById("radiusValue").textContent = `${state.radius}px`;
}

function setCollapsed(key, collapsed) {
  if (key === "arrange") state.arrangeCollapsed = collapsed;
  if (key === "edit") state.editCollapsed = collapsed;
  // 至少保留一个展开区域。
  if (state.arrangeCollapsed && state.editCollapsed) {
    if (key === "arrange") state.editCollapsed = false;
    else state.arrangeCollapsed = false;
  }
  apply();
}

function setMode(mode) {
  state.mode = mode;
  if (mode === "arrange") state.arrangeCollapsed = false;
  if (mode === "edit") state.editCollapsed = false;
  apply();
}

/* ── 事件 ───────────────────────────────────────────────────────────── */

document.querySelectorAll("[data-collapse]").forEach((button) => {
  button.addEventListener("click", (event) => {
    event.stopPropagation();
    const key = button.dataset.collapse;
    const collapsed = key === "arrange" ? state.arrangeCollapsed : state.editCollapsed;
    setCollapsed(key, !collapsed);
  });
});

document.querySelectorAll(".mode-tab").forEach((tab) => {
  tab.addEventListener("click", () => setMode(tab.dataset.mode));
});

document.getElementById("presetSplit").addEventListener("click", () => {
  state.arrangeCollapsed = false;
  state.editCollapsed = false;
  state.mode = "arrange";
  apply();
});

document.getElementById("presetArrange").addEventListener("click", () => {
  state.arrangeCollapsed = false;
  state.editCollapsed = true;
  state.mode = "arrange";
  apply();
});

document.getElementById("presetEdit").addEventListener("click", () => {
  state.arrangeCollapsed = true;
  state.editCollapsed = false;
  state.mode = "edit";
  apply();
});

document.getElementById("amHide").addEventListener("click", () => {
  state.amVisible = !state.amVisible;
  apply();
});

document.getElementById("themeSelect").addEventListener("change", (event) => {
  state.theme = event.target.value;
  apply();
});

document.getElementById("gapRange").addEventListener("input", (event) => {
  state.gap = Number(event.target.value);
  apply();
});

document.getElementById("radiusRange").addEventListener("input", (event) => {
  state.radius = Number(event.target.value);
  apply();
});

document.getElementById("amToggle").addEventListener("change", (event) => {
  state.amVisible = event.target.checked;
  apply();
});

document.getElementById("inspectorToggle").addEventListener("change", (event) => {
  state.inspectorVisible = event.target.checked;
  apply();
});

document.getElementById("roll").addEventListener("click", () => {
  document.querySelectorAll(".note.selected").forEach((el) => {
    el.classList.remove("selected");
  });
  selectionReadout.textContent = "未选择";
});

const designPanel = document.getElementById("designPanel");
const designOpen = document.getElementById("designOpen");
document.getElementById("designClose").addEventListener("click", () => {
  designPanel.classList.add("closed");
  designOpen.classList.add("visible");
});
designOpen.addEventListener("click", () => {
  designPanel.classList.remove("closed");
  designOpen.classList.remove("visible");
});

buildPianoKeys();
buildNotes();
buildVelocityMarkers();
apply();
