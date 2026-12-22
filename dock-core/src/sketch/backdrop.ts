// 场景背景：一场戏的「在哪」。都是淡淡的大色块加浅色线，不抢前面的人和东西；云会飘、星星会眨、海浪会动。
// 坐标：场景左上角是原点，标准大小 1600×900；左右各多画 400，画面比例不同也不露边。

import { Pen, noise, rnd, type Mark, type Pt } from "./ink.ts";

const S = Math.sin;
const LINE = "#ced4da";
const W = 1600;
const H = 900;
const L = -400;
const R = W + 400;

/** `dark`：天是黑的，前面的字和线要换成浅色；`own`：布景自带的东西，台上另外放了一个就让位（天上不会有两个太阳）；
 *  `dye`：在这里放什么，没写颜色时该是什么色（夕阳是红的）。 */
interface Def { note: string; floor: number; dark?: true; own?: readonly string[]; dye?: Readonly<Record<string, string>>; draw: (p: Pen, t: number, own: boolean) => void }

const flat = (fill: string) => ({ fill, ink: false as const });
const soft = (fill: string, w = 2.4) => ({ fill, ink: LINE, w });
const band = (p: Pen, y: number, fill: string, to = H + 200) => p.poly([[L, y], [R, y], [R, to], [L, to]], flat(fill));
const ground = (p: Pen, y: number, ink = "#c4cad0") => p.curve(Array.from({ length: 15 }, (_, i): Pt => [L + ((R - L) * i) / 14, y + noise(i * 0.7, 4) * 3]), { ink, w: 3 });
/** 连绵的山丘 / 浪。 */
const ridge = (p: Pen, y: number, amp: number, step: number, fill: string, seed: number, dx = 0, ink: string | false = LINE) => {
  const pts: Pt[] = [];
  for (let x = L - step; x <= R + step; x += step) pts.push([x + dx, y + noise(x / step + seed, seed) * amp]);
  p.curve([...pts], { ink: false });
  p.poly([...smoothed(pts), [R + step, H + 200], [L - step, H + 200]], { fill, ink: false });
  if (ink) p.curve(pts, { ink, w: 2.4 });
};
const smoothed = (pts: Pt[]): Pt[] => {
  const out: Pt[] = [];
  for (let i = 0; i < pts.length - 1; i++) {
    const [a, b, c, d] = [pts[Math.max(0, i - 1)], pts[i], pts[i + 1], pts[Math.min(pts.length - 1, i + 2)]];
    for (let k = 0; k < 6; k++) {
      const u = k / 6;
      const f = (j: 0 | 1) => 0.5 * (2 * b[j] + (c[j] - a[j]) * u + (2 * a[j] - 5 * b[j] + 4 * c[j] - d[j]) * u * u + (3 * b[j] - a[j] - 3 * c[j] + d[j]) * u * u * u);
      out.push([f(0), f(1)]);
    }
  }
  return out;
};
const puff = (p: Pen, x: number, y: number, k: number, fill = "#ffffff") => {
  p.at(x, y, () => {
    const pts: Pt[] = [[-78, 18], [-86, -8], [-54, -22], [-40, -52], [0, -56], [22, -38], [56, -40], [70, -10], [90, 4], [76, 20]];
    p.blob(pts, soft(fill, 2.6));
  }, { sx: k });
};
const clouds = (p: Pen, t: number, fill = "#ffffff", y = 0) => {
  for (const [x, yy, k, v] of [[120, 120, 1.15, 5], [680, 82, 0.8, 8], [1180, 150, 1.35, 4], [1620, 96, 0.9, 7]] as const) {
    const span = R - L + 300;
    puff(p, ((x - L + t * v) % span) + L - 120, y + yy + S(t * 0.4 + x) * 3, k, fill);
  }
};
const stars = (p: Pen, t: number, n: number, color: string, to = 640) => {
  for (let i = 0; i < n; i++) {
    const [x, y] = [L + rnd(i * 3.3 + 1) * (R - L), 30 + rnd(i * 7.1 + 2) * to];
    const k = 2.2 + rnd(i * 1.9) * 3.2;
    const tw = 0.55 + 0.45 * S(t * (1 + rnd(i) * 2) + i);
    if (i % 6 === 0) p.poly([[x, y - k * 2.6], [x + k * 0.7, y - k * 0.7], [x + k * 2.6, y], [x + k * 0.7, y + k * 0.7], [x, y + k * 2.6], [x - k * 0.7, y + k * 0.7], [x - k * 2.6, y], [x - k * 0.7, y - k * 0.7]], { fill: color, ink: false, alpha: tw });
    else p.ellipse(x, y, k * 0.8, k * 0.8, { fill: color, ink: false, alpha: tw });
  }
};
const windowAt = (p: Pen, x: number, y: number, w: number, h: number, t: number, sky = "#e7f5ff") => {
  p.rect(x, y, w, h, 8, soft("#ffffff", 3));
  p.rect(x + 12, y + 12, w - 24, h - 24, 4, soft(sky));
  p.ellipse(x + w * 0.62 + S(t * 0.15) * 14, y + h * 0.36, w * 0.14, h * 0.08, flat("#ffffff"));
  p.line([[x + w / 2, y + 12], [x + w / 2, y + h - 12]], { ink: LINE, w: 3 });
  p.line([[x + 12, y + h * 0.55], [x + w - 12, y + h * 0.55]], { ink: LINE, w: 3 });
  p.rect(x - 10, y + h, w + 20, 12, 3, soft("#f8f9fa"));
};

const DEFS = {
  room: { note: "a cosy room: window, shelf, floor", floor: 800, draw: (p, t) => {
    band(p, -200, "#fff9f0", 800);
    band(p, 800, "#f3e6d8");
    ground(p, 800, "#d9c4ae");
    windowAt(p, 150, 150, 250, 300, t);
    p.rect(1180, 260, 280, 14, 3, soft("#e9d5bf"));
    for (let i = 0; i < 7; i++) p.rect(1196 + i * 30, 260 - (56 + rnd(i + 2) * 30), 22, 56 + rnd(i + 2) * 30, 2, soft(["#d0ebff", "#ffe3e3", "#fff3bf", "#d3f9d8", "#e5dbff", "#ffe8cc", "#c5f6fa"][i]));
    p.rect(1250, 372, 150, 112, 4, soft("#ffffff", 3));
    p.poly([[1265, 464], [1302, 416], [1328, 442], [1352, 408], [1386, 464]], flat("#d3f9d8"));
  } },
  office: { note: "an office: big windows with the city behind", floor: 800, draw: (p, t) => {
    band(p, -200, "#f4f8fc", 800);
    for (let i = 0; i < 4; i++) {
      const x = 90 + i * 380;
      p.rect(x, 110, 300, 380, 6, soft("#e7f5ff", 3));
      for (let j = 0; j < 4; j++) { const h = 80 + rnd(i * 5 + j) * 170; p.rect(x + 14 + j * 70, 484 - h, 58, h, 2, flat(j % 2 ? "#d0e2f2" : "#dbe9f6")); }
      p.line([[x + 150, 112], [x + 150, 488]], { ink: LINE, w: 3 });
    }
    band(p, 800, "#e9ecef");
    ground(p, 800);
    void t;
  } },
  classroom: { note: "a classroom: long green board on the wall", floor: 810, draw: (p) => {
    band(p, -200, "#fffaf0", 810);
    p.rect(190, 90, 1220, 420, 10, { fill: "#e6f4ea", ink: "#c9b08d", w: 9 });
    p.rect(520, 512, 560, 12, 3, soft("#e9d5bf"));
    band(p, 810, "#f0e4d4");
    ground(p, 810, "#d9c4ae");
  } },
  city: { note: "a street with a skyline", floor: 800, draw: (p, t) => {
    band(p, -200, "#eef7ff", 800);
    clouds(p, t);
    for (let i = 0; i < 15; i++) { const h = 210 + rnd(i * 2.7) * 260; const x = L + i * 165; p.rect(x, 800 - h, 128, h, 3, flat(i % 3 ? "#d8e6f3" : "#cfdfee")); for (let k = 0; k < 10; k++) if (rnd(i * 13 + k) > 0.42) p.rect(x + 18 + (k % 3) * 34, 800 - h + 26 + Math.floor(k / 3) * 52, 18, 24, 2, flat("#f1f8ff")); }
    band(p, 800, "#e3e7eb");
    ground(p, 800);
    for (let i = 0; i < 9; i++) p.rect(L + 60 + i * 270, 858, 130, 8, 3, flat("#ffffff"));
  } },
  nature: { note: "green hills, clouds, a sun (its own: don't add another)", floor: 800, own: ["sun"], draw: (p, t, own) => {
    band(p, -200, "#eef8ff");
    if (own) p.ellipse(1320, 190, 74, 74, { fill: "#fff3bf", ink: "#ffe066", w: 3 });
    if (own) for (let i = 0; i < 12; i++) { const a = (i / 12) * Math.PI * 2 + t * 0.12; p.line([[1320 + Math.cos(a) * 94, 190 + S(a) * 94], [1320 + Math.cos(a) * 118, 190 + S(a) * 118]], { ink: "#ffe066", w: 4 }); }
    clouds(p, t);
    ridge(p, 600, 70, 260, "#e6f9e9", 3);
    ridge(p, 700, 50, 210, "#d3f4d8", 8);
    p.poly([[L, 800], [R, 800], [R, 1100], [L, 1100]], flat("#c3ecc9"));
    ground(p, 800, "#9fd6a8");
    for (let i = 0; i < 26; i++) { const x = L + rnd(i * 4.1) * (R - L); const y = 822 + rnd(i * 2.2) * 60; const w = S(t * 1.6 + i) * 2.4; p.curve([[x, y], [x - 3 + w, y - 12]], { ink: "#9fd6a8", w: 3 }); p.curve([[x + 6, y], [x + 9 + w, y - 14]], { ink: "#9fd6a8", w: 3 }); }
  } },
  sunset: { note: "evening: red sky, its own big red sun going down behind the hills", floor: 800, own: ["sun"], dye: { sun: "#ff7a45" }, draw: (p, t, own) => {
    for (const [y, c] of [[-200, "#f6dbe4"], [130, "#fadbd8"], [270, "#fddccb"], [400, "#ffe0bf"], [510, "#ffe6b8"]] as const) band(p, y, c);
    if (own) {
      p.ellipse(800, 640, 250, 250, flat("#ffdba6"));
      p.ellipse(800, 640, 188, 188, flat("#ffc98a"));
      p.ellipse(800, 640 + S(t * 0.2) * 3, 126, 126, { fill: "#ffa94d", ink: "#ff922b", w: 3 });
    }
    clouds(p, t * 0.7, "#fdeef0");
    for (const [x, y, w] of [[260, 330, 300], [1240, 380, 360], [900, 250, 220]] as const) p.blob([[x - w / 2, y], [x - w / 4, y - 13], [x + w / 4, y - 10], [x + w / 2, y + 2], [x + w / 5, y + 11], [x - w / 4, y + 10]], flat("#fff1e6"));
    ridge(p, 690, 50, 260, "#e9b8b3", 4, 0, "#d79d9b");
    band(p, 800, "#d9a5a8");
    ground(p, 800, "#c08a90");
  } },
  sky: { note: "up in the clouds", floor: 780, draw: (p, t) => {
    band(p, -200, "#e7f5ff");
    clouds(p, t);
    clouds(p, t * 0.6 + 90, "#f8fcff", 300);
    for (let i = 0; i < 12; i++) puff(p, L + 60 + i * 200 + S(t * 0.3 + i) * 12, 880 + rnd(i) * 40, 1.7);
  } },
  night: { note: "a dark night: bright moon (its own), stars, black hills", floor: 800, dark: true, own: ["moon"], draw: (p, t, own) => {
    for (const [y, c] of [[-200, "#232a4d"], [180, "#2a3259"], [400, "#323c68"], [560, "#3c4778"]] as const) band(p, y, c);
    if (own) {
      p.ellipse(1300, 190, 150, 150, { fill: "#39446f", ink: false });
      p.ellipse(1300, 190, 108, 108, { fill: "#4a5684", ink: false });
      p.ellipse(1300, 190, 70, 70, { fill: "#fff3bf", ink: "#ffe08a", w: 3 });
      p.ellipse(1278, 172, 12, 12, flat("#ffe59a"));
      p.ellipse(1322, 214, 8, 8, flat("#ffe59a"));
    }
    stars(p, t, 60, "#ffffff", 520);
    ridge(p, 660, 60, 240, "#262e54", 5, 0, "#4a5684");
    band(p, 800, "#1d2342");
    ground(p, 800, "#4a5684");
  } },
  space: { note: "outer space: black sky, stars, a ringed planet, the Earth far away", floor: 800, dark: true, own: ["globe"], draw: (p, t, own) => {
    band(p, -200, "#191c36");
    for (const [x, y, w, h, c] of [[420, 560, 620, 210, "#20244a"], [1180, 300, 700, 230, "#23264f"], [1000, 700, 520, 130, "#1f2346"]] as const) p.ellipse(x, y, w, h, flat(c));
    stars(p, t, 110, "#ffffff", 860);
    p.ellipse(220, 210, 86, 86, { fill: "#f2b880", ink: "#c98d56", w: 3 });
    p.curve([[95, 238], [150, 262], [250, 236], [350, 172]], { ink: "#ffd8a8", w: 7 });
    if (own) {
      p.ellipse(1420, 640, 130, 130, { fill: "#6fb3ee", ink: "#a5d8ff", w: 3 });
      p.blob([[1340, 590], [1400, 560], [1440, 600], [1390, 640]], flat("#8fdca8"));
    }
    p.ellipse(1240, 150, 30, 30, { fill: "#d9a0c0", ink: "#f3c4dc", w: 3 });
  } },
  sea: { note: "the sea with rolling waves", floor: 740, draw: (p, t) => {
    band(p, -200, "#f0faff");
    clouds(p, t);
    ridge(p, 700, 26, 130, "#d0ebff", 3, S(t * 0.8) * 40);
    ridge(p, 770, 24, 120, "#b9defa", 6, S(t * 0.9 + 2) * 46);
    ridge(p, 846, 22, 140, "#a5d3f5", 9, S(t + 4) * 40);
  } },
  lab: { note: "a science lab: shelves of flasks", floor: 800, draw: (p, t) => {
    band(p, -200, "#f3fbfa", 800);
    for (const y of [210, 380]) {
      p.rect(120, y, 480, 14, 3, soft("#dfe6e9"));
      p.rect(1010, y, 470, 14, 3, soft("#dfe6e9"));
      for (let i = 0; i < 12; i++) {
        const x = (i < 6 ? 150 : 1040) + (i % 6) * 74;
        const c = ["#c3fae8", "#ffdeeb", "#fff3bf", "#d0ebff", "#e5dbff", "#ffe8cc"][(i + y) % 6];
        p.poly([[x, y], [x + 46, y], [x + 28, y - 40], [x + 28, y - 66], [x + 18, y - 66], [x + 18, y - 40]], soft(c));
        if (i % 3 === 0) p.ellipse(x + 23 + S(t * 3 + i) * 3, y - 74 - ((t * 20 + i * 9) % 30), 3.4, 3.4, soft("#ffffff", 1.6));
      }
    }
    band(p, 800, "#e3ecec");
    ground(p, 800);
  } },
  data: { note: "inside the machine: circuit lines and blinking nodes", floor: 800, draw: (p, t) => {
    band(p, -200, "#f3f6fb");
    for (let i = 0; i < 16; i++) {
      const y = 70 + i * 54;
      const x0 = L + rnd(i * 3.7) * 900;
      const x1 = x0 + 260 + rnd(i * 5.1) * 520;
      const y1 = y + (rnd(i * 9.1) > 0.5 ? 40 : -40);
      const path: Pt[] = [[x0, y], [x1, y], [x1 + 40, y1], [x1 + 280, y1]];
      p.line(path, { ink: "#d6dfec", w: 4 });
      for (const [x, yy] of [path[0], path[3]]) p.ellipse(x, yy, 9, 9, { fill: "#ffffff", ink: "#c6d2e4", w: 3 });
      // 一个个小光点沿着线跑。
      const u = (t * 0.22 + rnd(i)) % 1;
      const l = x1 - x0 + 320;
      const x = x0 + l * u;
      p.ellipse(x, x < x1 ? y : x > x1 + 40 ? y1 : y + ((x - x1) / 40) * (y1 - y), 6, 6, flat(["#74c0fc", "#8ce99a", "#ffc078", "#b197fc"][i % 4]));
    }
  } },
  stage: { note: "a theatre stage: curtains and spotlight", floor: 790, draw: (p, t) => {
    band(p, -200, "#fdf3f3");
    p.poly([[700, -40], [900, -40], [1220 + S(t * 0.5) * 20, 800], [380 + S(t * 0.5) * 20, 800]], flat("#fffbe9"));
    p.ellipse(800 + S(t * 0.5) * 20, 806, 420, 46, flat("#fff3c9"));
    for (const k of [-1, 1]) for (let i = 0; i < 5; i++) {
      const x = 800 + k * (840 + i * 92 - 380);
      p.poly([[x - 50, -60], [x + 50, -60], [x + 46 + S(t * 0.9 + i) * 5, 800], [x - 46 + S(t * 0.9 + i) * 5, 800]], soft(i % 2 ? "#ffc9c9" : "#ffd8d8", 3));
    }
    for (let i = 0; i < 17; i++) p.poly([[L + i * 144, -60], [L + i * 144 + 144, -60], [L + i * 144 + 130, 60], [L + i * 144 + 72, 104], [L + i * 144 + 14, 60]], soft("#ffb8b8", 3));
    band(p, 790, "#f3ddc8");
    ground(p, 790, "#d9bfa4");
  } },
  kitchen: { note: "a kitchen: stove, hanging pans, tiles", floor: 800, draw: (p, t) => {
    band(p, -200, "#fffaf0", 800);
    for (let y = 330; y < 560; y += 58) p.line([[L, y], [R, y]], { ink: "#efe4d2", w: 2.4 });
    for (let x = L; x < R; x += 88) p.line([[x, 330], [x, 560]], { ink: "#efe4d2", w: 2.4 });
    p.rect(1190, 96, 380, 12, 3, soft("#e9d5bf"));
    for (let i = 0; i < 4; i++) p.at(1238 + i * 94, 108, () => {
      p.line([[0, 0], [0, 40]], { ink: LINE, w: 3 });
      p.ellipse(0, 72, 34 - i * 3, 30 - i * 2, soft(["#ffe3e3", "#e9ecef", "#fff3bf", "#d0ebff"][i], 3));
    }, { rot: S(t * 0.9 + i) * 2 });
    p.rect(110, 90, 420, 170, 8, soft("#f7e7d3", 3));
    p.line([[320, 92], [320, 258]], { ink: LINE, w: 3 });
    for (const x of [300, 340]) p.dot(x, 178, 5, "#d9c4ae");
    band(p, 800, "#f1e3d3");
    p.rect(L, 560, R - L, 240, 0, soft("#fbefe0", 3));
    p.rect(L, 548, R - L, 20, 0, soft("#eedcc6", 3));
    p.rect(1100, 590, 260, 180, 8, soft("#e9ecef", 3));
    p.rect(1126, 636, 208, 104, 8, soft("#ffe8cc", 3));
    for (const x of [1136, 1188, 1240, 1292]) p.dot(x + 12, 612, 7, "#ced4da");
    ground(p, 800, "#d9c4ae");
  } },
  library: { note: "a library: tall shelves full of books", floor: 800, draw: (p) => {
    band(p, -200, "#fdf6ec", 800);
    for (let c = 0; c < 6; c++) {
      const x0 = L + 30 + c * 410;
      p.rect(x0, 60, 370, 740, 6, soft("#f3e2cc", 3));
      for (let r = 0; r < 4; r++) {
        const y = 226 + r * 176;
        p.rect(x0, y, 370, 12, 0, soft("#e6cfb2"));
        for (let i = 0, x = x0 + 16; x < x0 + 330; i++) {
          const s = c * 97 + r * 31 + i;
          const w = 18 + rnd(s) * 18;
          const h = 84 + rnd(s * 1.7) * 52;
          if (rnd(s * 2.3) > 0.1) p.rect(x, y - h, w, h, 2, flat(["#dbe9f6", "#fbe0e0", "#fbf1c9", "#dcf2df", "#e8e1fa", "#fbe6d0"][Math.floor(rnd(s * 3.1) * 6)]));
          x += w + 4;
        }
      }
    }
    band(p, 800, "#eadac6");
    ground(p, 800, "#cfb796");
  } },
  village: { note: "a village: little houses, trees, a path", floor: 800, draw: (p, t) => {
    band(p, -200, "#eef8ff");
    clouds(p, t);
    ridge(p, 610, 60, 300, "#e2f6e5", 4);
    for (let i = 0; i < 8; i++) {
      const x = L + 60 + i * 300;
      const h = 150 + rnd(i * 2.1) * 50;
      p.rect(x, 790 - h, 170, h, 3, soft(["#fff3e0", "#fdeaea", "#eaf4fd", "#f6f0fd"][i % 4], 3));
      p.poly([[x - 18, 790 - h], [x + 85, 698 - h], [x + 188, 790 - h]], soft(["#f8cfc4", "#cfe0f3", "#f3dcb4", "#d6ecd2"][i % 4], 3));
      p.rect(x + 66, 714, 40, 76, 3, soft("#e9d5bf"));
      for (const dx of [18, 118]) p.rect(x + dx, 820 - h, 34, 34, 3, soft("#ffffff"));
      p.line([[x + 226, 790], [x + 226, 730]], { ink: "#c9b08d", w: 9 });
      p.ellipse(x + 226 + S(t * 0.8 + i) * 2, 694, 34, 44, soft("#cdeecb", 3));
    }
    band(p, 800, "#e9e3d6");
    ground(p, 800, "#cdbfa5");
  } },
  factory: { note: "a factory floor: pipes, gauges, turning wheels", floor: 800, draw: (p, t) => {
    band(p, -200, "#f5f7f9", 800);
    for (const [y, c] of [[120, "#dfe9f2"], [210, "#e8ecef"]] as const) {
      p.rect(L, y, R - L, 34, 0, soft(c, 3));
      for (let x = L + 120; x < R; x += 320) p.rect(x, y - 8, 26, 50, 4, soft("#ced9e3", 3));
    }
    for (const [x, k] of [[250, 1], [860, 1.5], [1390, 0.8]] as const) {
      p.ellipse(x, 380, 62, 62, soft("#ffffff", 4));
      const a = -2.4 + (0.5 + 0.5 * S(t * k + x)) * 3;
      p.line([[x, 380], [x + Math.cos(a) * 42, 380 + S(a) * 42]], { ink: "#e8a0a0", w: 5 });
      p.dot(x, 380, 6, "#ced4da");
    }
    for (const x of [550, 1130]) {
      for (let i = 0; i < 9; i++) {
        const a = (i / 9) * Math.PI * 2 + t * 0.4 * (x > 800 ? -1 : 1);
        p.ellipse(x + Math.cos(a) * 70, 420 + S(a) * 70, 15, 15, flat("#e3e8ee"));
      }
      p.ellipse(x, 420, 68, 68, soft("#e9eef3", 3));
      p.ellipse(x, 420, 22, 22, soft("#ffffff", 3));
    }
    p.rect(L, 640, R - L, 30, 0, soft("#dde3e9", 3));
    band(p, 800, "#e2e6ea");
    ground(p, 800);
  } },
  underwater: { note: "under the sea: light rays, bubbles, weeds", floor: 810, draw: (p, t) => {
    band(p, -200, "#def3fb");
    for (let i = 0; i < 5; i++) {
      const x = 60 + i * 360 + S(t * 0.4 + i) * 26;
      p.poly([[x, -60], [x + 110, -60], [x + 250, 830], [x + 40, 830]], { fill: "#f1fbff", ink: false, alpha: 0.6 });
    }
    ridge(p, 700, 40, 260, "#c9e8f4", 6, 0, false);
    band(p, 810, "#f6ead0");
    ground(p, 810, "#dcc89c");
    for (let i = 0; i < 12; i++) {
      const x = L + 80 + i * 200 + rnd(i) * 70;
      const h = 90 + rnd(i * 3) * 130;
      p.curve([0, 1, 2, 3, 4].map((k): Pt => [x + S(t * 1.1 + k * 0.9 + i) * k * 5, 816 - (h * k) / 4]), { ink: i % 2 ? "#a9dcb4" : "#b9e3d5", w: 13 });
    }
    for (let i = 0; i < 20; i++) {
      const r = 5 + rnd(i * 2) * 9;
      p.ellipse(L + rnd(i * 5) * (R - L) + S(t + i) * 8, 830 - ((t * (26 + rnd(i) * 30) + rnd(i * 9) * 900) % 900), r, r, soft("#f4fcff", 2.2));
    }
  } },
  desert: { note: "a desert: dunes and a hot sun (its own)", floor: 800, own: ["sun"], draw: (p, t, own) => {
    band(p, -200, "#fff8ec");
    if (own) p.ellipse(300, 190, 80, 80, { fill: "#ffe3a8", ink: "#ffd27a", w: 3 });
    ridge(p, 640, 60, 330, "#ffefd2", 2);
    ridge(p, 730, 40, 280, "#fde4bb", 7);
    band(p, 800, "#f9d9a5");
    ground(p, 800, "#e6bd80");
    for (const x of [150, 1430]) { p.tube([[x, 800], [x, 610]], 34, 30, soft("#cfeecb", 3)); p.tube([[x, 720], [x - 52, 712], [x - 54, 650]], 22, 20, soft("#cfeecb", 3)); p.tube([[x, 690], [x + 50, 682], [x + 52, 630]], 22, 20, soft("#cfeecb", 3)); }
    void t;
  } },
} as const satisfies Record<string, Def>;

export type Backdrop = keyof typeof DEFS;
export const BACKDROP_NAMES = Object.keys(DEFS) as Backdrop[];
export const isBackdrop = (k: string): k is Backdrop => k in DEFS;
export const backdropNote = (k: Backdrop): string => DEFS[k].note;
/** 地面有多高：人站在这条线上最自然。 */
export const backdropFloor = (k: Backdrop): number => DEFS[k].floor;

/** 天是黑的：前面的字、线要换成浅色，人要描一圈边。 */
export const backdropDark = (k: Backdrop): boolean => (DEFS[k] as Def).dark === true;

export const backdropDye = (k: Backdrop, prop: string): string | undefined => (DEFS[k] as Def).dye?.[prop];

/** 画一张背景。线条不抖（大片的东西抖起来晃眼），只有云、星星、浪在动。`placed`：台上另外放了哪些物件，布景自带的同一样就不画。 */
export function drawBackdrop(kind: Backdrop, t: number, placed?: ReadonlySet<string>): Mark[] {
  const p = new Pen(7, 3, 0.8);
  const d = DEFS[kind] as Def;
  d.draw(p, t, !d.own?.some((o) => placed?.has(o)));
  return p.marks;
}
