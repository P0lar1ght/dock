// 语音输入：输入框发送键左边的麦克风，本机 SpeechAnalyzer 听写（src-tauri/dictation），
// 录音时输入框下方展开跟着声音起伏的字符柱。只在这里往宿主登记，宿主不 import 本目录。

import { registerComposerInput } from "../registry";
import { VoiceInput } from "./VoiceInput";

registerComposerInput(VoiceInput);
