import { Activity } from "./views/Activity";
import { Console } from "./views/console/Console";
import { Debug } from "./views/debug/Debug";
import { Probes } from "./views/Probes";
import { ConfirmDialog, NavRail, StatusBar, Toasts, TopBar } from "./shell";
import { useApp } from "./store/app";
import { ViewBoundary } from "./ui";

export function App() {
  const view = useApp((s) => s.view);
  return (
    <div className="app">
      <TopBar />
      <div className="body">
        <NavRail />
        <main>
          <ViewBoundary resetKey={view}>
            {view === "console" && <Console />}
            {view === "debug" && <Debug />}
            {view === "probes" && <Probes />}
            {view === "activity" && <Activity />}
          </ViewBoundary>
        </main>
      </div>
      <StatusBar />
      <Toasts />
      <ConfirmDialog />
    </div>
  );
}
