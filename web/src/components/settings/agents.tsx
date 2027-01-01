// What an Agent's row and page both say of it.

import { Presence } from "kumimono";

import type { Agent } from "@/client";

export function plural(n: number, one: string, many = `${one}s`): string {
  return `${n} ${n === 1 ? one : many}`;
}

/** Whether it's online, or disabled. */
export function AgentState({ agent }: { agent: Agent }) {
  return <Presence online={agent.online}>{!agent.enabled ? "Disabled" : agent.online ? "Online" : "Offline"}</Presence>;
}
