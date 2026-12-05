// 文件面板里的文本编辑器（CodeMirror 6）：按文件名按需加载语言；⌘S 保存；保留 CRLF 换行。
// 只在点了「编辑」后挂上：看文件仍走面板原来的只读视图（Shiki 高亮）。

import { useEffect, useRef } from "react";
import { basicSetup, EditorView } from "codemirror";
import { Compartment, EditorState } from "@codemirror/state";
import { keymap } from "@codemirror/view";
import { indentWithTab } from "@codemirror/commands";
import { LanguageDescription, type LanguageSupport } from "@codemirror/language";
import { languages } from "@codemirror/language-data";
import type { FileEditorProps } from "../registry";
import { rhaiLanguage } from "./rhai";

const theme = EditorView.theme({
  "&": { height: "100%", maxHeight: "100%", fontSize: "12.5px", backgroundColor: "#ffffff" },
  "&.cm-focused": { outline: "none" },
  ".cm-scroller": { overflow: "auto", fontFamily: "var(--font-mono)", lineHeight: "21px" },
  ".cm-content": { padding: "12px 0", caretColor: "#0a84ff" },
  ".cm-gutters": { backgroundColor: "#ffffff", border: "none", color: "#c7c7cc" },
  ".cm-lineNumbers .cm-gutterElement": { padding: "0 12px 0 16px", fontSize: "12px" },
  ".cm-activeLine": { backgroundColor: "#0a84ff0a" },
  ".cm-activeLineGutter": { backgroundColor: "transparent", color: "#8e8e93" },
  ".cm-cursor": { borderLeftColor: "#0a84ff", borderLeftWidth: "2px" },
  "&.cm-focused .cm-selectionBackground, .cm-selectionBackground, ::selection": { backgroundColor: "#0a84ff33" },
  ".cm-panels": { backgroundColor: "#f5f5f7", borderColor: "#e5e5ea" },
  ".cm-searchMatch": { backgroundColor: "#ffd60a55" },
});

/** 按文件名选高亮。`.rhai` 不在语言包里，用本目录的分词。 */
function languageFor(name: string): Promise<LanguageSupport | null> {
  if (name.toLowerCase().endsWith(".rhai")) return Promise.resolve(rhaiLanguage());
  return LanguageDescription.matchFilename(languages, name)?.load() ?? Promise.resolve(null);
}

export function CodeEditor({ path, initial, onChange, onSave, onCursor, line }: FileEditorProps) {
  const host = useRef<HTMLDivElement>(null);
  const latest = useRef({ onChange, onSave, onCursor });
  latest.current = { onChange, onSave, onCursor };

  useEffect(() => {
    const language = new Compartment();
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
          theme,
        ],
      }),
    });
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
      view.destroy();
    };
  }, [path, initial, line]);

  // 外层是 flex 子项，高度由剩余空间定，不按文档长高。编辑器绝对铺满这一层，
  // .cm-scroller 才有固定视口，多出来的行在里面滚，而不是把整页撑高后被裁掉。
  return (
    <div className="relative min-h-0 w-full flex-1 overflow-hidden">
      <div ref={host} className="absolute inset-0 overflow-hidden" />
    </div>
  );
}
