// Settings' sections (#1338): the User's own, then, for an Administrator, who
// has access, then the server's, which every User sees the same.

import { Link } from "@tanstack/react-router";
import type { SettingsGroup } from "kumimono";
import {
  Bot,
  CircleUser,
  FolderTree,
  Languages,
  Server,
  ShieldCheck,
  SlidersHorizontal,
  Ticket,
  User,
  Users,
} from "lucide-react";

/** Access is an Administrator's alone: nobody else can do anything there. */
export const settingsGroups = (admin: boolean): SettingsGroup[] => [
  {
    label: "Account",
    sections: [
      {
        label: "Preferences",
        icon: SlidersHorizontal,
        description: "Theme, accent, dates and lists",
        link: <Link to="/settings/preferences" />,
      },
      {
        label: "Names and Variants",
        icon: Languages,
        description: "Which form of titles and names you see",
        link: <Link to="/settings/names" />,
      },
      {
        label: "Security",
        icon: ShieldCheck,
        description: "Your password and single sign-on",
        link: <Link to="/settings/security" />,
      },
      {
        label: "API tokens",
        icon: Ticket,
        description: "For scripts and AI agents that act as you",
        link: <Link to="/settings/tokens" />,
      },
      {
        label: "Discogs",
        icon: CircleUser,
        description: "Your account, for linking Collections",
        link: <Link to="/settings/discogs" />,
      },
    ],
  },
  ...(admin
    ? [
        {
          label: "Access",
          sections: [
            {
              label: "Users",
              description: "Who can sign in, and their roles",
              icon: User,
              link: <Link to="/settings/users" />,
            },
            {
              label: "User groups",
              description: "Users to share Collections with together",
              icon: Users,
              link: <Link to="/settings/user-groups" />,
            },
          ],
        },
      ]
    : []),
  {
    label: "System",
    sections: [
      {
        label: "Agents and Drives",
        icon: Server,
        description: "The ripping and library machines",
        link: <Link to="/settings/agents" />,
      },
      {
        label: "Media libraries",
        icon: FolderTree,
        description: "Where Rips go, and how files are named",
        link: <Link to="/settings/media-libraries" />,
      },
      {
        label: "MCP server",
        icon: Bot,
        description: "For AI agents such as Claude Code",
        link: <Link to="/settings/mcp" />,
      },
    ],
  },
];
