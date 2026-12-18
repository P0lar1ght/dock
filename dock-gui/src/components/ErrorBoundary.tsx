// 渲染出错的兜底：一块界面抛错只换掉那一块，不让整棵 React 树卸掉（整窗白屏）。
// - `page`：整窗兜底（main.tsx），只剩「重试 / 重新加载」；
// - `pane`：面板、对话区、画布卡片里的一块，显示哪块出错 + 错误信息，能重试、能关。
// `resetKey` 变了（换会话、换面板）自动重来；错误连同组件栈打到控制台（Web Inspector 里看）。

import { Component, type ErrorInfo, type ReactNode } from "react";

type Props = {
  /** 出错的是哪块（「画布」「对话」）。 */
  label: string;
  children: ReactNode;
  variant?: "page" | "pane";
  /** 变了就清掉错误重新渲染。 */
  resetKey?: unknown;
  /** 给了就多一个「关闭」（面板出错时还能关掉它）。 */
  onClose?: () => void;
};

type State = { error: Error | null; resetKey: unknown };

export class ErrorBoundary extends Component<Props, State> {
  state: State = { error: null, resetKey: this.props.resetKey };

  static getDerivedStateFromError(error: unknown): Partial<State> {
    return { error: error instanceof Error ? error : new Error(String(error)) };
  }

  static getDerivedStateFromProps(props: Props, state: State): Partial<State> | null {
    return Object.is(props.resetKey, state.resetKey) ? null : { error: null, resetKey: props.resetKey };
  }

  componentDidCatch(error: unknown, info: ErrorInfo) {
    console.error(`[${this.props.label}] 渲染出错`, error, info.componentStack);
  }

  private retry = () => this.setState({ error: null });

  render() {
    const { error } = this.state;
    if (!error) return this.props.children;
    const { label, variant = "pane", onClose } = this.props;
    const page = variant === "page";
    return (
      <div
        role="alert"
        // 整窗那种自带不透底：原生玻璃下窗口是透明的（dock-gui/AGENTS.md）。
        className={`flex min-h-0 min-w-0 flex-1 flex-col items-center justify-center gap-3 p-6 text-center ${page ? "h-screen bg-pane" : ""}`}
        data-tauri-drag-region={page ? "" : undefined}
      >
        <div className="text-[13px] font-semibold text-ink">{label}出错了</div>
        <div className="max-w-[420px] select-text break-words font-mono text-[11.5px] leading-[1.5] text-ink-4">
          {error.message || error.name}
        </div>
        <div className="flex items-center gap-2">
          <button
            type="button"
            onClick={this.retry}
            className="motion-colors h-7 rounded-[7px] border border-line px-3 text-[12px] text-ink-2 hover:bg-hover"
          >
            重试
          </button>
          {page ? (
            <button
              type="button"
              onClick={() => location.reload()}
              className="motion-colors h-7 rounded-[7px] border border-line px-3 text-[12px] text-ink-2 hover:bg-hover"
            >
              重新加载
            </button>
          ) : (
            onClose && (
              <button
                type="button"
                onClick={onClose}
                className="motion-colors h-7 rounded-[7px] border border-line px-3 text-[12px] text-ink-2 hover:bg-hover"
              >
                关闭
              </button>
            )
          )}
        </div>
      </div>
    );
  }
}
