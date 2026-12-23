import { useState, type ReactNode } from "react";
import { signinUrl } from "../backends";
import { gateSignIn, takesGate } from "../appshell";

/** The way to the sign-in of the gate that turned this page's calls away. A
 *  browser opens it in a new tab. In the app that tab would be the system
 *  browser, whose session is of no use here, so the shell opens it instead and
 *  brings the session back to this window. An app that does not, or that
 *  refuses this gate, gets the link. */
export function GateSignIn({ login, base, className, children }: { login: string; base: string; className?: string; children: ReactNode }) {
  const [refused, setRefused] = useState(false);
  if (takesGate(login) && !refused)
    return (
      <button type="button" className={className ?? "mini"} title="Sign in with your browser, which brings you back here" onClick={() => void gateSignIn(login).catch(() => setRefused(true))}>
        {children}
      </button>
    );
  return (
    <a href={signinUrl(login, base || location.origin)} target="_blank" rel="noreferrer" className={className}>
      {children}
    </a>
  );
}
