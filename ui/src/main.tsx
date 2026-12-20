import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { appReady, onTokenChanged } from "./appshell";
import { installSoftKeys } from "./softkeys";
import { registerWorker } from "./install";
import { startPush } from "./pushclient";
import { holdStillWhenAway } from "./stillness";
import { tokenChanged } from "./store";
import { startShareIn } from "./takeshare";
import "@fontsource-variable/instrument-sans/wght.css";
import "@fontsource-variable/jetbrains-mono/wght.css";
import "./styles.css";

function start(): void {
  installSoftKeys();
  // before the app reads the address: a share comes in as ?share=<id>
  startShareIn();
  // another window of the app kept or dropped a token
  onTokenChanged(tokenChanged);

  const el = document.getElementById("root");
  if (el) {
    createRoot(el).render(
      <StrictMode>
        <App />
      </StrictMode>,
    );
  }
  registerWorker();
  startPush();
  // a window behind another app draws no endless motion
  holdStillWhenAway();
}

// inside the app the shell's hello brings the tokens, so nothing reads one before it answers
void appReady().then(start);
