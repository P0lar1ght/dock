// 一句话 → 说它时的神态：没指定姿势和情绪时，按话里的意思挑。只看字面，挑错了也是个合理的样子。

import type { Mood, PoseName } from "dock-core/sketch";

export interface Feel { pose: PoseName; mood: Mood; emote?: string }

const RULES: [RegExp, Feel][] = [
  [/大家好|你好|嗨|哈喽|欢迎|\bhello\b|\bhi\b|\bhey\b|\bwelcome\b/i, { pose: "wave", mood: "happy" }],
  [/再见|拜拜|谢谢|感谢|下次见|\bbye\b|\bthanks?\b|\bthank you\b/i, { pose: "wave", mood: "love" }],
  [/太棒|成功|搞定|完成了|赢了|胜利|恭喜|终于|做到了|完美|\byay\b|\bsuccess|\bdone!|\bcongrat|\bperfect\b/i, { pose: "cheer", mood: "joy" }],
  [/答案(就)?是|秘诀|关键(就)?(在|是)|原来|办法(就)?是|想到|灵感|诀窍|\bthe (key|trick|answer|secret)\b|\baha\b|\bidea\b/i, { pose: "idea", mood: "star", emote: "bulb" }],
  [/为什么|怎么(会|办|回事|做到)|到底|难道|究竟|\bwhy\b|\bhow (do|does|can|come)\b/i, { pose: "scratch", mood: "confused", emote: "?" }],
  [/崩溃|炸了|糟糕|完蛋|救命|灾难|出大事|\bcrash|\bdisaster|\boh no\b|\bpanic\b/i, { pose: "panic", mood: "shocked", emote: "sweat" }],
  [/小心|注意|千万别|不要|禁止|危险|警告|停(下|一下)|\bstop\b|\bcareful\b|\bwarning\b|\bnever\b|\bdon'?t\b/i, { pose: "stop", mood: "determined", emote: "!" }],
  [/居然|竟然|没想到|惊人|天啊|哇|不可思议|\bwow\b|\bamazing\b|\bsurpris|\bincredibl/i, { pose: "startle", mood: "surprised", emote: "!" }],
  [/失败|错误|出错|丢(了|失)|坏了|不幸|可惜|遗憾|难过|伤心|\bfail|\berror\b|\blost\b|\bsad\b|\bunfortunate/i, { pose: "facepalm", mood: "sad" }],
  [/生气|愤怒|讨厌|受不了|烦(死|人)|\bangry\b|\bhate\b|\bannoy/i, { pose: "stomp", mood: "angry" }],
  [/累|慢(得|死|吞)|等(了|到)很久|没完没了|无聊|\btired\b|\bslow\b|\bboring\b|\bforever\b/i, { pose: "tired", mood: "tired" }],
  [/害怕|担心|紧张|可怕|\bscared?\b|\bworr(y|ied)\b|\bafraid\b/i, { pose: "beg", mood: "worried" }],
  [/秘密|悄悄|偷偷|小声|\bsecret|\bpsst\b|\bquietly\b/i, { pose: "whisper", mood: "smug" }],
  [/飞快|超快|极快|瞬间|冲|\bfast\b|\bquick|\binstant/i, { pose: "point", mood: "star" }],
  [/想象|假设|如果|假如|想一想|想想|思考|\bimagine\b|\bsuppose\b|\bwhat if\b|\bthink\b/i, { pose: "think", mood: "thinking" }],
  [/看(这里|这|一下|看)?[，,：:]|请看|来看|这(里|边|就是|个就是)|\blook\b|\bhere(?:'s| is)\b|\bsee\b/i, { pose: "present", mood: "happy" }],
  [/第[一二三四五六七八九十\d]|首先|其次|最后|然后|接着|\bfirst\b|\bsecond\b|\bthird\b|\bfinally\b|\bthen\b/i, { pose: "point", mood: "happy" }],
  [/但是|不过|可是|然而|问题(是|在|来)|麻烦|\bbut\b|\bhowever\b|\bproblem\b/i, { pose: "stop", mood: "worried" }],
  [/所以|因此|就这样|总之|也就是说|简单(说|来说)|\bso\b|\btherefore\b|\bin short\b/i, { pose: "explain", mood: "proud" }],
];
const PLAIN: Feel[] = [
  { pose: "explain", mood: "happy" },
  { pose: "talk", mood: "calm" },
  { pose: "present", mood: "happy" },
  { pose: "talk", mood: "curious" },
];

/** 这句话怎么演。`i` = 第几句：平淡的句子轮着换姿势，不会一直一个样。 */
export function feel(text: string, i = 0): Feel {
  // 开头、结尾的话最说明语气：先看前半句命中的规则，再看整句。
  for (const part of [text.slice(0, 14), text]) for (const [re, f] of RULES) if (re.test(part)) return f;
  if (/[？?]\s*$/.test(text)) return { pose: "scratch", mood: "curious", emote: "?" };
  if (/[！!]\s*$/.test(text)) return { pose: "cheer", mood: "joy" };
  return PLAIN[i % PLAIN.length];
}
