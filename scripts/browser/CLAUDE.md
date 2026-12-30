# scripts/browser

What the two headless checks drive. The root `CLAUDE.md` has the commands, the WebKit run and the setup on a Mac. Add a line here when a check drives something new.

## check.sh

`check.sh` starts a scratch server and `check.ts` drives the built page on it:

- the first load
- every view
- the page inside a stand-in app shell (`fakeShell`: the shell's token on the page's calls and none in localStorage, the line for an old shell, the waiting count sent to the shell, hello asked again on the shell's `canopy-shell` event, the line and try again for a token store that is down, the offer to remove a sign-in left in the page's own storage, and the token on a write from the Library's frame)
- a phone (the top bar's first row, a panel's section tabs, field sizes)
- the runs pill's menu
- the prompt rail of a chat of twelve messages (its ticks, a tick's card, a click, the keys from an empty message box and not from a draft, and a phone's bar at the timeline's foot)
- a side question asked from a run's box (its line, the ask, the thread beside the run at 1400 px and over it on a phone, and the column back after a reload at both)
- the level (a new browser on intermediate before and after a reload; at intermediate the quiet top bar in one row with its menu, a pick from it, the chip's own key and the focus after Escape, a turn's commands folded in a run's timeline and a fold still open after the sheet closes and opens, and the start box with its chips, its branch menu and more options, opening on a new worktree where the checkout is in use, and the full pre-flight's fewer options back to the box; at advanced the bar's two rows, every step and the pre-flight's dialog; the board grouped by state at both; and the bar's rows on a phone at each)
- a second backend that is down (the backend chip's rust count on a phone, its names at 1400 px, and the quiet bar's menu naming both)
- the manager view (a goal kept in the run log opens as ended; a live goal with five cards at 1440, 900 and 390 px, with its equip sheet on a phone, a card's files chip cut inside its lane, a tree card's lane and a project card's lane whose open project opens the sheet over the goal; the overview with one goal and a project; standing managers (create, status digest, memory save/undo, new-goal pick, 390 px layout and second-press remove against the real server); the new box at 1440 and 390 px on a goal, its `@` menu and a file's chip, then on a project with the words and chip kept and, at 1440, start project sending the form; the command line's `new`; and the top bar's + new)
- a right-click's "open in its own window" (a repo's panel out to its window and back, "waiting on you" in a window of its list and back when that closes, a repo's row opened from that list, a window that offers none of itself, the view's own window, and a phone's copy)
- the same row on what stands for a thing (a chat's chip on a card, an agent's row in "waiting on you", the board's tile, a chat's row in a window with no dock, and a phone's long press on a chip)
- a shell (the board grouped by what is open, each card where the backend's shells put it, and, while a stand-in Claude runs in it, its card under agent open and its live row drawing the shell as an agent whose click brings the shell up; its screen's menu with nothing selected, copy of a word, a paste, Shift and the menu key opening none, its window and a phone's sheet; the caret's menu beside the +, closed by a second press, its plain shell and a phone's sheet; and its row in the shells list opened in a window)
- agents opened as chats (the setting pressed in Settings and kept over a reload, the `+` menu's chat rows, a chat started from one as a tab beside the shells with no new shell, its tab brought back by the runs pill, a chat from the pre-flight with "shell in canopy" on strip, tab and window, and the guided panel's chat foot at 1400 px and on a phone)
- a chat's `+` (its menu's rows, the commands and the skills put in a first message, files picked, pasted and dropped, and the sent message with its picture, at 1400 px and on a phone; and the `+` in the start box at both sizes and in the pre-flight, with the file named in the start)
- quick replies (the list changed in Settings, given to the backend and taken by a second browser, a phone, the chips over a waiting chat's box at 1400 px and on a phone, a tap that sends, the defaults put back from a third browser and taken by a fourth left open, with no reload, "say" on a phone's key bar under a shell, and "say" in a shell screen's menu on a real shell)
- the two load failures

## people.sh

`people.sh` drives people, roles, teams and invites on a scratch server that enforces who calls and signs no loopback page in: the first code, a member joining from an invite link on a phone, a viewer typing theirs, a pair approved as someone else, off, on, remove and sign out.
