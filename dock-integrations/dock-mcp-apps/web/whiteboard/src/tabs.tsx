import { useEffect, useRef, useState } from "react";

export interface PageMeta {
  id: string;
  title: string;
}

export function TabsBar({
  pages,
  activeId,
  busy,
  inline,
  onSwitch,
  onCreate,
  onRename,
  onDelete,
}: {
  pages: readonly PageMeta[];
  activeId: string;
  busy: boolean;
  inline: boolean;
  onSwitch: (id: string) => void;
  onCreate: () => void;
  onRename: (id: string, title: string) => void;
  onDelete: (id: string) => void;
}) {
  const [editingId, setEditingId] = useState<string | null>(null);
  const [draft, setDraft] = useState("");
  const inputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    if (editingId) {
      inputRef.current?.focus();
      inputRef.current?.select();
    }
  }, [editingId]);

  const list = pages.length > 0 ? pages : [{ id: activeId || "main", title: "画布 1" }];
  if (inline && list.length <= 1) return null;

  const commitRename = () => {
    if (!editingId) return;
    const id = editingId;
    const title = draft.trim();
    setEditingId(null);
    const orig = list.find((p) => p.id === id)?.title;
    if (title && title !== orig) onRename(id, title);
  };

  return (
    <div className={`tabs-bar ${busy ? "is-busy" : ""}`} role="tablist" aria-label="白板页面">
      <div className="tabs-scroll">
        {list.map((p) => {
          const active = p.id === activeId;
          const editing = !inline && editingId === p.id;
          return (
            <div
              key={p.id}
              role="tab"
              aria-selected={active}
              className={`tab-item ${active ? "is-active" : ""}`}
              onClick={() => {
                if (!busy && !editing && !active) onSwitch(p.id);
              }}
              onDoubleClick={() => {
                if (!inline && !busy) {
                  setEditingId(p.id);
                  setDraft(p.title);
                }
              }}
              title={inline ? p.title : `${p.title}（双击重命名）`}
            >
              {editing ? (
                <input
                  ref={inputRef}
                  className="tab-input"
                  value={draft}
                  maxLength={40}
                  onChange={(e) => setDraft(e.target.value)}
                  onBlur={commitRename}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      e.preventDefault();
                      commitRename();
                    } else if (e.key === "Escape") {
                      e.preventDefault();
                      setEditingId(null);
                    }
                  }}
                />
              ) : (
                <span className="tab-title">{p.title}</span>
              )}
              {!inline && list.length > 1 && !editing && (
                <button
                  type="button"
                  className="tab-close"
                  aria-label={`删除 ${p.title}`}
                  title="删除页面"
                  onClick={(e) => {
                    e.stopPropagation();
                    if (!busy) onDelete(p.id);
                  }}
                >
                  ×
                </button>
              )}
            </div>
          );
        })}
      </div>
      {!inline && (
        <button
          type="button"
          className="tab-add"
          onClick={onCreate}
          disabled={busy}
          title="新建页面"
          aria-label="新建页面"
        >
          + 新建页
        </button>
      )}
    </div>
  );
}
