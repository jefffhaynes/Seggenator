import { Activity } from "./views/Activity";
import { Console } from "./views/console/Console";
import { Debug } from "./views/debug/Debug";
import { Probes } from "./views/Probes";
import { ConfirmDialog, NavRail, StatusBar, Toasts, TopBar } from "./shell";
import { useApp } from "./store/app";

export function App() {
  const view = useApp((s) => s.view);
  return (
    <div className="app">
      <TopBar />
      <div className="body">
        <NavRail />
        <main>
          {view === "console" && <Console />}
          {view === "debug" && <Debug />}
          {view === "probes" && <Probes />}
          {view === "activity" && <Activity />}
        </main>
      </div>
      <StatusBar />
      <Toasts />
      <ConfirmDialog />
    </div>
  );
}
