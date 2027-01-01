// The Media library a Rip goes into: one on the Drive's own Agent, since a
// library elsewhere needs transfers (#57). Says why the suggested one is.

import { Link } from "@tanstack/react-router";
import { Field, Select, Text, TextLink } from "kumimono";

import type { Agent, MediaLibrary } from "@/client";

export function LibraryField({
  label,
  libraries,
  value,
  why,
  onChange,
  agent,
}: {
  label: string;
  libraries: MediaLibrary[];
  value: number | undefined;
  why?: string;
  onChange: (id: number) => void;
  agent: Agent;
}) {
  if (libraries.length === 0) {
    return (
      <Text size="small" muted>
        {agent.name} has no Media library to rip into.{" "}
        <TextLink link={<Link to="/settings/media-libraries" />}>Add one on it</TextLink> first.
      </Text>
    );
  }
  return (
    <Field label={label} hint={why && why.charAt(0).toUpperCase() + why.slice(1)}>
      <Select
        options={libraries.map((library) => ({
          value: String(library.id),
          label: `${library.name} on ${agent.name}`,
        }))}
        value={value == null ? undefined : String(value)}
        onValueChange={(id) => id !== undefined && onChange(Number(id))}
      />
    </Field>
  );
}
