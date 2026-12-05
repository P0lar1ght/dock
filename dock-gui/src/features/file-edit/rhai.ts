// Rhai（source.rhai）的高亮。语言包里没有这一种，用流式分词接上编辑器自带的配色。
import { LanguageSupport, StreamLanguage, type StringStream } from "@codemirror/language";
import { tags as t } from "@lezer/highlight";

const KEYWORDS = new Set([
  "fn",
  "let",
  "const",
  "if",
  "else",
  "for",
  "in",
  "while",
  "loop",
  "return",
  "break",
  "continue",
  "switch",
  "import",
  "export",
  "as",
  "private",
  "this",
  "new",
  "throw",
  "try",
  "catch",
  "type",
]);

interface State {
  mode: "normal" | "block" | "string";
  quote: string;
}

const parser = StreamLanguage.define<State>({
  name: "rhai",
  startState: (): State => ({ mode: "normal", quote: "" }),
  token(stream: StringStream, state: State) {
    if (state.mode === "block") {
      if (stream.match("*/")) {
        state.mode = "normal";
        return "comment";
      }
      stream.next();
      return "comment";
    }
    if (state.mode === "string") {
      if (stream.match("\\")) {
        stream.next();
        return "string";
      }
      if (stream.match(state.quote)) {
        state.mode = "normal";
        return "string";
      }
      stream.next();
      return "string";
    }
    if (stream.eatSpace()) return null;
    if (stream.match("//")) {
      stream.skipToEnd();
      return "comment";
    }
    if (stream.match("/*")) {
      state.mode = "block";
      return "comment";
    }
    const quote = stream.peek();
    if (quote === '"' || quote === "'" || quote === "`") {
      stream.next();
      state.mode = "string";
      state.quote = quote;
      return "string";
    }
    if (stream.match(/^0x[0-9a-fA-F]+/) || stream.match(/^\d[\d_]*(?:\.\d+)?/)) return "number";
    if (stream.match(/^[A-Za-z_][\w]*/)) {
      const word = stream.current();
      if (KEYWORDS.has(word)) return "keyword";
      if (word === "true" || word === "false") return "bool";
      return stream.peek() === "(" ? "function" : "variableName";
    }
    if (stream.match(/^(=>|==|!=|<=|>=|&&|\|\||->)/) || stream.match(/^[#+\-*/%=<>!&|]/)) return "operator";
    if (stream.match(/^[()[\]{},.;:]/)) return "bracket";
    stream.next();
    return null;
  },
  languageData: { commentTokens: { line: "//", block: { open: "/*", close: "*/" } } },
  tokenTable: {
    keyword: t.keyword,
    comment: t.comment,
    string: t.string,
    number: t.number,
    bool: t.bool,
    operator: t.operator,
    function: t.function(t.variableName),
    variableName: t.variableName,
    bracket: t.bracket,
  },
});

export const rhaiLanguage = () => new LanguageSupport(parser);
