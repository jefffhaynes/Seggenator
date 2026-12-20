import { Activity } from "./views/Activity";
import { Console } from "./views/console/Console";
import { Debug } from "./views/debug/Debug";
import { Flash } from "./views/Flash";
import { Probes } from "./views/Probes";
import { ConfirmDialog, NavRail, StatusBar, Toasts, TopBar } from "./shell";
import { useApp } from "./store/app";
import { ViewBoundary } from "./ui";

export function App() {
  const view = useApp((s) => s.view);
  return (
    <div className="app">
      <TopBar />
      <div className="app-body">
        <NavRail />
        <main>
          <ViewBoundary resetKey={view}>
            {view === "console" && <Console />}
            {view === "debug" && <Debug />}
            {view === "flash" && <Flash />}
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
