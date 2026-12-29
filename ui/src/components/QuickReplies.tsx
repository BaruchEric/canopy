import { useState } from "react";
import { DEFAULT_QUICK_REPLIES, QUICK_REPLIES, quickLabel, quickRepliesFrom, quickRepliesText } from "../quickreplies";
import { useStore } from "../store";

/** When a row of quick replies shows: `always` beside a box of its own (a
 *  chat's console), `focused` only while its box has the focus (the agents
 *  board, where every tile has a box and a row in each would crowd them). */
export type QuickShow = "always" | "focused";

/**
 * This browser's quick replies as a row of chips (FR-094): one tap sends
 * the reply as it stands, with no stop in the box on the way. Nothing is
 * drawn for an emptied list. A chip acts on the click and keeps the focus
 * where it was on pointer down, so a row that shows only while its box has
 * the focus does not close under the finger, and a phone's keyboard stays
 * as it was.
 */
export function QuickReplies({
  onPick,
  disabled,
  show,
  what,
}: {
  onPick: (reply: string) => void;
  disabled: boolean;
  show: QuickShow;
  /** what a tap does with a reply, for the chip's hover: "Sends" or "Types into its shell" */
  what: string;
}) {
  const replies = useStore((s) => s.settings.quickReplies);
  if (replies.length === 0) return null;
  return (
    <div className={`quick-replies ${show}`} role="group" aria-label="Quick replies">
      {replies.map((reply) => (
        <button
          key={reply}
          type="button"
          className="quick-reply"
          disabled={disabled}
          title={`${what} "${reply}". Settings, this device, has the list.`}
          onPointerDown={(e) => e.preventDefault()}
          onClick={() => onPick(reply)}
        >
          {quickLabel(reply)}
        </button>
      ))}
    </div>
  );
}

/**
 * The list's row in Settings, this device: a box with one reply a line.
 * What is typed stays as typed while the list kept is its tidy reading
 * (`quickRepliesFrom`), saved on every change like every other setting, so
 * a half-typed line never jumps under the caret.
 */
export function QuickRepliesRow() {
  const replies = useStore((s) => s.settings.quickReplies);
  const setSetting = useStore((s) => s.setSetting);
  const [draft, setDraft] = useState(() => quickRepliesText(replies));
  const write = (text: string) => {
    setDraft(text);
    setSetting("quickReplies", quickRepliesFrom(text));
  };
  const lines = draft.split("\n").filter((l) => l.trim() !== "").length;
  const isDefault = quickRepliesText(replies) === quickRepliesText(DEFAULT_QUICK_REPLIES);
  return (
    <section className="settings-row">
      <h3 className="panel-label">quick replies</h3>
      <textarea
        className="settings-input quick-box"
        rows={Math.min(QUICK_REPLIES.max, Math.max(3, draft.split("\n").length))}
        value={draft}
        spellCheck={false}
        placeholder="one reply a line"
        aria-label="Quick replies, one a line"
        onChange={(e) => write(e.target.value)}
      />
      <div className="key-row">
        <button type="button" className="mini" disabled={isDefault} onClick={() => write(quickRepliesText(DEFAULT_QUICK_REPLIES))}>
          back to the defaults
        </button>
        {lines > QUICK_REPLIES.max && <span className="settings-hint">only the first {QUICK_REPLIES.max} are kept</span>}
      </div>
      <p className="settings-hint">
        One reply a line. Each is a chip that sends on one tap: over a chat's message box while the chat waits for your next
        message, over the box that types into an agent's shell while that box has the focus, and under "say" on the key bar a
        phone or tablet shows below a shell. An empty box turns the chips off. Kept in this browser.
      </p>
    </section>
  );
}
