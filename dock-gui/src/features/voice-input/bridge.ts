// 语音输入的 Tauri 桥（src-tauri/src/dictation.rs）：拉起本机听写助手，事件一行一个 JSON 经 Channel 回来。
// 浏览器里（没有 Tauri）用不了。

import { Channel, invoke } from "@tauri-apps/api/core";
import { IN_TAURI } from "../../components/chrome";

export type DictationEvent =
  | { event: "ready"; locale: string }
  | { event: "status"; text: string }
  /** 各频段音量（0–1，低频在前），每帧 `hop` 秒。 */
  | { event: "levels"; hop: number; frames: number[][] }
  /** 到目前为止定下来的 + 还在变的那段。 */
  | { event: "text"; final: string; partial: string }
  | { event: "done" }
  | { event: "error"; message: string }
  /** 助手进程没了（正常收尾、出错、被取消都会有）。 */
  | { event: "exit" };

export const dictationAvailable = IN_TAURI;

/** 识别的语言：跟系统首选语言走（中文默认普通话），助手认不得会报错说明。 */
export function dictationLocale(): string {
  const lang = navigator.language || "zh-CN";
  return /^zh(-Hans)?$/i.test(lang) ? "zh-CN" : lang;
}

export async function startDictation(onEvent: (e: DictationEvent) => void): Promise<number> {
  const channel = new Channel<string>();
  channel.onmessage = (line) => {
    try {
      onEvent(JSON.parse(line) as DictationEvent);
    } catch {
      // 不是 JSON 的行不认。
    }
  };
  return invoke<number>("dictation_start", { locale: dictationLocale(), onEvent: channel });
}

export const stopDictation = (id: number) => invoke<void>("dictation_stop", { id });

export const cancelDictation = (id: number) => invoke<void>("dictation_cancel", { id });
