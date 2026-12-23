// 角色：一个人穿什么、长什么样。人都用同一副骨架（pose.ts），换的只是头发、帽子、衣服、道具。

import { C } from "./ink.ts";

export type Hair = "short" | "side" | "spiky" | "bob" | "long" | "bun" | "tail" | "twin" | "curly" | "tuft" | "messy" | "bald" | "grandpa" | "mohawk" | "none";
export type Hat = "" | "cap" | "hardhat" | "chef" | "crown" | "beret" | "police" | "wizard" | "headphones" | "deerstalker" | "grad" | "santa" | "straw" | "beanie" | "party" | "nurse" | "pirate" | "astronaut" | "hood" | "headset";
export type Glasses = "" | "round" | "square" | "shades" | "goggles" | "monocle" | "mask" | "eyepatch";
export type Top = "tee" | "hoodie" | "shirt" | "suit" | "coat" | "dress" | "apron" | "overalls" | "uniform" | "robe" | "sweater" | "stripes" | "armor" | "vest" | "space";
export type Creature = "human" | "robot" | "cat" | "dog" | "rabbit" | "bear" | "fox" | "panda" | "frog" | "alien" | "ghost" | "bug" | "virus" | "slime" | "devil" | "angel" | "skeleton";

export interface Look {
  kind: Creature;
  skin: string;
  hair: Hair;
  hairColor: string;
  hat: Hat;
  hatColor: string;
  glasses: Glasses;
  beard: "" | "stubble" | "full" | "mustache" | "long";
  top: Top;
  color: string;
  color2: string;
  legs: string;
  skirt: boolean;
  shoes: string;
  extra: "" | "tie" | "bowtie" | "scarf" | "cape" | "backpack" | "badge" | "stethoscope" | "pencil" | "wings" | "medal" | "lanyard";
  extraColor: string;
  /** 身高（1 = 大人）。 */
  size: number;
  /** 空着手时平常拿什么。 */
  tool: string;
}

const SKIN = "#ffe3cf";
const TAN = "#f3c7a1";
const DEEP = "#c98f63";
const BASE: Look = {
  kind: "human", skin: SKIN, hair: "short", hairColor: "#495057", hat: "", hatColor: C.blue, glasses: "", beard: "", top: "tee", color: C.blue, color2: "#ffffff",
  legs: "#74808c", skirt: false, shoes: "#495057", extra: "", extraColor: C.red, size: 1, tool: "",
};

const ROLES = {
  // Dock 自己：围橙围巾、耳朵上别一支铅笔的画画人。
  host: { look: { hair: "messy", hairColor: "#5c4a3d", top: "sweater", color: "#8ce0d3", legs: "#5c7080", shoes: C.orange, extra: "scarf", extraColor: "#ff922b", tool: "marker" }, note: "the narrator: messy hair, teal sweater, orange scarf (this is you)" },
  me: { look: { hair: "tuft", hairColor: "#6b4f3a", color: "#ffd8a8", legs: "#748ffc", shoes: "#f1f3f5" }, note: "an everyday person: the user, a customer, anyone" },
  woman: { look: { hair: "bob", hairColor: "#6b4226", top: "sweater", color: C.pink, legs: "#748ffc", shoes: "#f8f9fa" }, note: "a woman with a bob" },
  man: { look: { hair: "side", hairColor: "#343a40", top: "shirt", color: C.blue, legs: "#5c677d" }, note: "a man in a shirt" },
  dev: { look: { hair: "messy", hairColor: "#343a40", glasses: "square", hat: "headphones", hatColor: "#ff6b6b", top: "hoodie", color: C.violet, legs: "#5c677d", shoes: "#f8f9fa", tool: "laptop" }, note: "developer: headphones, glasses, hoodie" },
  designer: { look: { hair: "bob", hairColor: "#e8590c", hat: "beret", hatColor: "#c2255c", top: "stripes", color: "#495057", legs: "#343a40", tool: "tablet" }, note: "designer: beret and stripes" },
  boss: { look: { hair: "side", hairColor: "#495057", top: "suit", color: "#5c7cfa", legs: "#4263eb", shoes: "#343a40", extra: "tie", extraColor: C.redD, tool: "briefcase" }, note: "manager in a suit and tie" },
  pm: { look: { hair: "tail", hairColor: "#8a5a2b", top: "vest", color: "#ffd43b", color2: "#ffffff", legs: "#495057", extra: "lanyard", extraColor: C.blueD, tool: "clipboard" }, note: "product manager with a lanyard" },
  teacher: { look: { hair: "bun", hairColor: "#5c4033", glasses: "round", top: "suit", color: "#69db7c", legs: "#5c677d", skirt: true, tool: "pointer" }, note: "teacher with a bun and round glasses" },
  student: { look: { hair: "short", hairColor: "#343a40", top: "tee", color: "#ffec99", legs: "#4dabf7", extra: "backpack", extraColor: "#ff8787", size: 0.88, tool: "book" }, note: "student with a backpack" },
  doctor: { look: { hair: "side", hairColor: "#6b4f3a", top: "coat", color: "#ffffff", color2: "#a5d8ff", legs: "#74808c", extra: "stethoscope", extraColor: "#495057", tool: "clipboard" }, note: "doctor in a white coat" },
  scientist: { look: { hair: "curly", hairColor: "#ced4da", glasses: "goggles", top: "coat", color: "#ffffff", color2: "#b2f2bb", legs: "#495057", tool: "flask" }, note: "scientist with goggles" },
  engineer: { look: { hair: "short", hairColor: "#5c4033", hat: "hardhat", hatColor: "#ffd43b", top: "overalls", color: "#4dabf7", color2: "#ffc078", legs: "#4dabf7", shoes: "#8a5a2b", tool: "wrench" }, note: "builder in a hard hat" },
  chef: { look: { hair: "short", hairColor: "#495057", hat: "chef", hatColor: "#ffffff", beard: "mustache", top: "apron", color: "#ffffff", color2: "#ffa8a8", legs: "#868e96", tool: "pan" }, note: "cook in a tall white hat" },
  police: { look: { hair: "short", hairColor: "#343a40", hat: "police", hatColor: "#4263eb", top: "uniform", color: "#5c7cfa", legs: "#364fc7", extra: "badge", extraColor: "#ffd43b", tool: "stop-sign" }, note: "guard / police: checks and blocks" },
  courier: { look: { hair: "short", hairColor: "#6b4f3a", hat: "cap", hatColor: "#ff922b", top: "uniform", color: "#ffa94d", legs: "#5c677d", tool: "package" }, note: "delivers packages and messages" },
  detective: { look: { hair: "short", hairColor: "#5c4033", hat: "deerstalker", hatColor: "#c08b5c", top: "coat", color: "#d9a873", color2: "#fff3bf", legs: "#7a5c3e", tool: "magnifier" }, note: "detective: looks for clues, debugs" },
  hacker: { look: { hair: "none", hat: "hood", hatColor: "#495057", glasses: "mask", top: "hoodie", color: "#495057", legs: "#343a40", shoes: "#212529", tool: "laptop" }, note: "hooded attacker" },
  thief: { look: { hair: "none", hat: "beanie", hatColor: "#343a40", glasses: "mask", beard: "stubble", top: "stripes", color: "#343a40", legs: "#495057", tool: "money-bag" }, note: "striped thief" },
  king: { look: { hair: "short", hairColor: "#c08b5c", hat: "crown", hatColor: "#ffd43b", beard: "full", top: "robe", color: "#e03131", color2: "#ffffff", legs: "#7048e8", extra: "cape", extraColor: "#7048e8" }, note: "king: the one in charge" },
  queen: { look: { hair: "long", hairColor: "#e8a33d", hat: "crown", hatColor: "#ffd43b", top: "dress", color: "#d0bfff", color2: "#7048e8", legs: "#d0bfff", skirt: true }, note: "queen / princess" },
  wizard: { look: { hair: "none", hat: "wizard", hatColor: "#7048e8", beard: "long", hairColor: "#e9ecef", top: "robe", color: "#9775fa", color2: "#ffd43b", legs: "#5f3dc4", tool: "wand" }, note: "wizard: does the magic" },
  hero: { look: { hair: "side", hairColor: "#343a40", glasses: "", top: "uniform", color: "#4dabf7", legs: "#e03131", shoes: "#e03131", extra: "cape", extraColor: "#e03131" }, note: "superhero with a cape" },
  astronaut: { look: { hair: "short", hairColor: "#6b4f3a", hat: "astronaut", hatColor: "#ffffff", top: "space", color: "#f1f3f5", color2: "#ff922b", legs: "#e9ecef", shoes: "#adb5bd", tool: "flag" }, note: "astronaut in a suit" },
  pirate: { look: { hair: "messy", hairColor: "#343a40", hat: "pirate", hatColor: "#343a40", glasses: "eyepatch", beard: "stubble", top: "vest", color: "#8a5a2b", color2: "#ffa8a8", legs: "#495057", tool: "sword" }, note: "pirate" },
  farmer: { look: { skin: TAN, hair: "short", hairColor: "#8a5a2b", hat: "straw", hatColor: "#ffe066", top: "overalls", color: "#4dabf7", color2: "#ff8787", legs: "#4dabf7", shoes: "#8a5a2b", tool: "plant" }, note: "farmer in a straw hat" },
  support: { look: { skin: TAN, hair: "long", hairColor: "#343a40", hat: "headset", hatColor: "#495057", top: "shirt", color: "#96f2d7", legs: "#5c677d", tool: "phone" }, note: "support agent with a headset" },
  nurse: { look: { hair: "bun", hairColor: "#c2255c", hat: "nurse", hatColor: "#ffffff", top: "dress", color: "#ffffff", color2: "#ff8787", legs: "#ffffff", skirt: true, tool: "syringe" }, note: "nurse" },
  athlete: { look: { skin: DEEP, hair: "short", hairColor: "#212529", top: "tee", color: "#ff8787", color2: "#ffffff", legs: "#c98f63", shoes: "#4dabf7", extra: "medal", extraColor: "#ffd43b", tool: "trophy" }, note: "runner with a medal" },
  musician: { look: { hair: "mohawk", hairColor: "#e64980", glasses: "shades", top: "vest", color: "#343a40", color2: "#f783ac", legs: "#343a40", tool: "guitar" }, note: "rock musician" },
  graduate: { look: { hair: "long", hairColor: "#5c4033", hat: "grad", hatColor: "#343a40", top: "robe", color: "#495057", color2: "#ffd43b", legs: "#343a40", tool: "scroll" }, note: "graduate in cap and gown" },
  granny: { look: { hair: "bun", hairColor: "#dee2e6", glasses: "round", top: "dress", color: "#eebefa", color2: "#ffffff", legs: "#ffe3cf", skirt: true, size: 0.94, tool: "tea" }, note: "grandmother: the non-expert reader" },
  grandpa: { look: { hair: "grandpa", hairColor: "#e9ecef", glasses: "round", beard: "mustache", top: "vest", color: "#c0a080", color2: "#ffffff", legs: "#868e96", size: 0.96, extra: "bowtie", extraColor: C.redD }, note: "grandfather" },
  kid: { look: { hair: "tuft", hairColor: "#8a5a2b", top: "overalls", color: "#ff8787", color2: "#ffec99", legs: "#ff8787", shoes: "#4dabf7", size: 0.74, tool: "balloon" }, note: "small child, asks why" },
  girl: { look: { hair: "twin", hairColor: "#e8a33d", top: "dress", color: "#fcc2d7", color2: "#ffffff", legs: "#ffe3cf", skirt: true, size: 0.76, tool: "lollipop" }, note: "small girl with pigtails" },
  santa: { look: { hair: "none", hat: "santa", hatColor: "#e03131", beard: "long", hairColor: "#ffffff", top: "robe", color: "#e03131", color2: "#ffffff", legs: "#c92a2a", shoes: "#343a40", tool: "gift" }, note: "Santa: gives things out" },
  clown: { look: { skin: "#fff5f5", hair: "curly", hairColor: "#ff6b6b", hat: "party", hatColor: "#845ef7", top: "overalls", color: "#ffd43b", color2: "#74c0fc", legs: "#ffd43b", shoes: "#e03131", extra: "bowtie", extraColor: "#40c057" }, note: "clown" },
  // —— 不是人 ——
  robot: { look: { kind: "robot", skin: "#e9ecef", color: "#a5d8ff", color2: "#ffd43b", legs: "#ced4da", shoes: "#868e96" }, note: "an AI agent / a program" },
  cat: { look: { kind: "cat", skin: "#ffc078", color: "#ffec99", legs: "#ffc078", shoes: "#ffffff" }, note: "a cat" },
  dog: { look: { kind: "dog", skin: "#e6b588", color: "#74c0fc", legs: "#e6b588", shoes: "#ffffff" }, note: "a loyal dog: fetches things" },
  rabbit: { look: { kind: "rabbit", skin: "#fff0f6", color: "#fcc2d7", legs: "#fff0f6", shoes: "#ffffff" }, note: "a rabbit: fast" },
  bear: { look: { kind: "bear", skin: "#c9925e", color: "#ff8787", legs: "#c9925e", shoes: "#a8743f" }, note: "a bear" },
  fox: { look: { kind: "fox", skin: "#ff922b", color: "#96f2d7", legs: "#ff922b", shoes: "#343a40" }, note: "a clever fox" },
  panda: { look: { kind: "panda", skin: "#ffffff", color: "#b2f2bb", legs: "#343a40", shoes: "#343a40" }, note: "a panda" },
  frog: { look: { kind: "frog", skin: "#8ce99a", color: "#ffec99", legs: "#8ce99a", shoes: "#51cf66" }, note: "a frog" },
  alien: { look: { kind: "alien", skin: "#b2f2bb", color: "#9775fa", color2: "#ffd43b", legs: "#7048e8", shoes: "#5f3dc4", size: 0.86 }, note: "an alien: something unfamiliar" },
  devil: { look: { kind: "devil", skin: "#ff8787", color: "#343a40", legs: "#495057", shoes: "#212529", extra: "wings", extraColor: "#c92a2a", size: 0.9 }, note: "the tempting bad idea" },
  angel: { look: { kind: "angel", hair: "curly", hairColor: "#ffd43b", top: "robe", color: "#ffffff", color2: "#ffd43b", legs: "#ffffff", extra: "wings", extraColor: "#ffffff", size: 0.9 }, note: "the good advice" },
  skeleton: { look: { kind: "skeleton", skin: "#f8f9fa", color: "#495057", legs: "#f8f9fa", shoes: "#f8f9fa" }, note: "waited far too long" },
  ghost: { look: { kind: "ghost", skin: "#f3f0ff", color: "#e5dbff" }, note: "a ghost: gone, stale, haunting" },
  bug: { look: { kind: "bug", skin: "#ff8787", color: "#e03131", color2: "#343a40", legs: "#343a40", size: 0.8 }, note: "a software bug, mischievous" },
  virus: { look: { kind: "virus", skin: "#b197fc", color: "#7048e8", legs: "#5f3dc4", size: 0.8 }, note: "a virus / malware" },
  slime: { look: { kind: "slime", skin: "#8ce9c5", color: "#38d9a9", legs: "#38d9a9", size: 0.72 }, note: "a cute blob: data, a token, a task" },
} as const satisfies Record<string, { look: Partial<Look>; note: string }>;

export type Role = keyof typeof ROLES;
export const ROLE_NAMES = Object.keys(ROLES) as Role[];
export const isRole = (r: string): r is Role => r in ROLES;
export const roleNote = (r: Role): string => ROLES[r].note;
/** 整只一个颜色的：换色换的是整只，不是边角。 */
const BLOBS: readonly Creature[] = ["ghost", "bug", "virus", "slime"];
const deeper = (hex: string): string => /^#[0-9a-f]{6}$/i.test(hex) ? `#${[1, 3, 5].map((i) => Math.round(parseInt(hex.slice(i, i + 2), 16) * 0.72).toString(16).padStart(2, "0")).join("")}` : hex;
export const lookOf = (r: Role, over: Partial<Look> = {}): Look => {
  const look: Partial<Look> = ROLES[r].look;
  const dyed = look.kind && BLOBS.includes(look.kind) && over.color && !over.skin ? { skin: over.color, color: deeper(over.color), legs: deeper(over.color) } : {};
  return { ...BASE, ...(look.kind && look.kind !== "human" ? { hair: "none" as const } : {}), ...look, ...over, ...dyed };
};
