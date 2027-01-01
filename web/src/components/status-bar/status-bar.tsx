// The status bar, on the Kit's: a slim line at the bottom of the content
// area that expands to a row per task (a drawer on phones). What's in it is
// `tasks.ts`.

import { Link } from "@tanstack/react-router";
import { StatusBar as KitStatusBar, type StatusTask as KitStatusTask } from "kumimono";

import type { StatusTask } from "@/components/status-bar/tasks";

export function StatusBar({ tasks }: { tasks: StatusTask[] }) {
  return <KitStatusBar tasks={tasks.map(kitTask)} idleLink={{ label: "Jobs", link: <Link to="/jobs" /> }} />;
}

function kitTask({ action, ...task }: StatusTask): KitStatusTask {
  if (!action) return task;
  const { href, ...rest } = action;
  return { ...task, action: href ? { ...rest, link: <Link to={href} /> } : rest };
}
