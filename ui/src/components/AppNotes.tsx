/* The lines a page shows about the canopy app it runs in (FR-093), above the
   bar and on the sign-in screen: an app older than the page, a bridge the
   page cannot reach or that refused it, a token store the app could not
   read, and a sign-in an older app left in the page's own storage. A browser
   shows none of them. */

import { useState } from "react";
import { appTooOld, bridgeBarred, inApp, noBridge, vaultDown } from "../appshell";
import { dropLeftTokens, leftTokens, originOf, readToken } from "../callerToken";

export const TOO_OLD = "This canopy app is older than this page expects. Update the app.";

/** an https page in a Mac app from before the shell reached such pages */
export const NO_BRIDGE =
  "This canopy app cannot reach its bridge from this address yet, so this page runs as it does in a browser. Sign-ins stay in the page's own storage, not the Keychain, and the app shows no menu bar count, dock badge or notifications of its own. Update the app.";

/** the shell's reply handlers gave no hello */
export const BARRED =
  "The canopy app did not hand this page its sign-ins. A sign-in here lasts until this window closes, and the app shows no menu bar count, dock badge or notifications of its own.";

/** hello answered, and the shell could not read its store */
export const VAULT_DOWN = "The canopy app could not reach its token store, the Keychain on a Mac. A sign-in here lasts until this window closes.";

/** tokens in the page's own storage that the shell's store never took in */
export const LEFT = "This window's own storage still holds a sign-in from before the app kept them in its token store. The app does not use it.";

/** `loaded` says the grove loaded. Only then, and with a sign-in the shell
 *  keeps for this address, does the page offer to remove what an older app
 *  left behind. */
export function AppNotes({ loaded }: { loaded: boolean }) {
  const [left, setLeft] = useState(() => leftTokens());
  const signedIn = loaded && inApp() && readToken(originOf("")) !== null;
  const again = (
    <button type="button" className="mini" title="Load the page again and ask the app once more" onClick={() => window.location.reload()}>
      try again
    </button>
  );
  return (
    <>
      {appTooOld() && <p className="app-note">{TOO_OLD}</p>}
      {noBridge() && <p className="app-note">{NO_BRIDGE}</p>}
      {bridgeBarred() && (
        <p className="app-note" role="alert">
          {BARRED} {again}
        </p>
      )}
      {vaultDown() && (
        <p className="app-note" role="alert">
          {VAULT_DOWN} {again}
        </p>
      )}
      {signedIn && left.length > 0 && (
        <p className="app-note">
          {LEFT}{" "}
          <button
            type="button"
            className="mini"
            title="Remove the older sign-in from this window's own storage"
            onClick={() => {
              dropLeftTokens();
              setLeft(leftTokens());
            }}
          >
            remove it
          </button>
        </p>
      )}
    </>
  );
}
