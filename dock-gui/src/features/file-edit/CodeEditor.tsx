// 文件面板里的文本编辑器（CodeMirror 6）：按文件名按需加载语言；⌘S 保存；保留 CRLF 换行。
// 只在点了「编辑」后挂上：看文件仍走面板原来的只读视图（Shiki 高亮）。

import { useEffect, useRef } from "react";
import { basicSetup, EditorView } from "codemirror";
import { Compartment, EditorState } from "@codemirror/state";
import { keymap } from "@codemirror/view";
import { indentWithTab } from "@codemirror/commands";
import { defaultHighlightStyle, HighlightStyle, LanguageDescription, syntaxHighlighting, type LanguageSupport } from "@codemirror/language";
import { languages } from "@codemirror/language-data";
import { ld } from "../../dock/colors";
import { useDarkTheme } from "../../dock/prefs";
import type { FileEditorProps } from "../registry";
import { rhaiLanguage } from "./rhai";

/** 编辑器外观。颜色写成 light-dark()（跟着主题变）；`dark` 让 CodeMirror 自带的提示框、搜索栏也用深色。 */
const theme = (dark: boolean) =>
  EditorView.theme(
    {
      "&": { height: "100%", maxHeight: "100%", fontSize: "12.5px", backgroundColor: ld("#ffffff", "#28282b") },
      "&.cm-focused": { outline: "none" },
      ".cm-scroller": { overflow: "auto", fontFamily: "var(--font-mono)", lineHeight: "21px" },
      ".cm-content": { padding: "12px 0", caretColor: "#0a84ff" },
      ".cm-gutters": { backgroundColor: ld("#ffffff", "#28282b"), border: "none", color: ld("#c7c7cc", "#58585e") },
      ".cm-lineNumbers .cm-gutterElement": { padding: "0 12px 0 16px", fontSize: "12px" },
      ".cm-activeLine": { backgroundColor: "#0a84ff0a" },
      ".cm-activeLineGutter": { backgroundColor: "transparent", color: ld("#8e8e93", "#85858c") },
      ".cm-cursor": { borderLeftColor: "#0a84ff", borderLeftWidth: "2px" },
      "&.cm-focused .cm-selectionBackground, .cm-selectionBackground, ::selection": { backgroundColor: "#0a84ff33" },
      ".cm-panels": { backgroundColor: ld("#f5f5f7", "#2c2c30"), borderColor: ld("#e5e5ea", "#3a3a3e") },
      ".cm-searchMatch": { backgroundColor: "#ffd60a55" },
    },
    { dark },
  );

/**
 * 语法高亮：CodeMirror 自带那套的颜色是给白底配的（#708、#a11…），深色里换成和白色对半混的亮色，
 * 色相不变。浅色里和原来一样。
 */
const highlight = HighlightStyle.define(
  defaultHighlightStyle.specs.map((spec) =>
    typeof spec.color === "string" ? { ...spec, color: ld(spec.color, `color-mix(in oklab, ${spec.color} 55%, #fff)`) } : spec,
  ),
);

/** 按文件名选高亮。`.rhai` 不在语言包里，用本目录的分词。 */
function languageFor(name: string): Promise<LanguageSupport | null> {
  if (name.toLowerCase().endsWith(".rhai")) return Promise.resolve(rhaiLanguage());
  return LanguageDescription.matchFilename(languages, name)?.load() ?? Promise.resolve(null);
}

export function CodeEditor({ path, initial, onChange, onSave, onCursor, line }: FileEditorProps) {
  const host = useRef<HTMLDivElement>(null);
  const latest = useRef({ onChange, onSave, onCursor });
  latest.current = { onChange, onSave, onCursor };
  const dark = useDarkTheme();
  const darkRef = useRef(dark);
  darkRef.current = dark;
  /** 编辑器和换主题用的格子：换了主题只重配外观，不重建编辑器（光标、撤销都在）。 */
  const editor = useRef<{ view: EditorView; look: Compartment } | null>(null);

  useEffect(() => {
    const language = new Compartment();
    const look = new Compartment();
    const tellCursor = (view: EditorView) => {
      const pos = view.state.selection.main.head;
      const row = view.state.doc.lineAt(pos);
      latest.current.onCursor?.(row.number, pos - row.from + 1);
    };
    const view = new EditorView({
      parent: host.current!,
      state: EditorState.create({
        doc: initial,
        extensions: [
          basicSetup,
          keymap.of([
            {
              key: "Mod-s",
              preventDefault: true,
              run: () => {
                latest.current.onSave();
                return true;
              },
            },
            indentWithTab,
          ]),
          language.of([]),
          // Windows 换行的文件存回去还是 CRLF。
          /\r\n/.test(initial) ? EditorState.lineSeparator.of("\r\n") : [],
          EditorView.updateListener.of((u) => {
            if (u.docChanged) latest.current.onChange(() => u.view.state.doc.toString());
            if (u.docChanged || u.selectionSet) tellCursor(u.view);
          }),
          look.of(theme(darkRef.current)),
          syntaxHighlighting(highlight),
        ],
      }),
    });
    editor.current = { view, look };
    const name = path.slice(path.lastIndexOf("/") + 1);
    let alive = true;
    languageFor(name)
      .then((support) => {
        if (alive && support) view.dispatch({ effects: language.reconfigure(support) });
      })
      .catch(() => {});
    if (line) {
      const at = view.state.doc.line(Math.min(Math.max(1, line), view.state.doc.lines));
      view.dispatch({ selection: { anchor: at.from }, effects: EditorView.scrollIntoView(at.from, { y: "center" }) });
    }
    tellCursor(view);
    view.focus();
    return () => {
      alive = false;
      editor.current = null;
      view.destroy();
    };
  }, [path, initial, line]);

  useEffect(() => {
    const e = editor.current;
    if (e) e.view.dispatch({ effects: e.look.reconfigure(theme(dark)) });
  }, [dark]);

  // 外层是 flex 子项，高度由剩余空间定，不按文档长高。编辑器绝对铺满这一层，
  // .cm-scroller 才有固定视口，多出来的行在里面滚，而不是把整页撑高后被裁掉。
  return (
    <div className="relative min-h-0 w-full flex-1 overflow-hidden">
      <div ref={host} className="absolute inset-0 overflow-hidden" />
    </div>
  );
}
