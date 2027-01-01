// A Collection's Discogs condition options ("Collection · Discogs: needs a
// look, condition options", "Collection · map condition options, and the
// first import's pointer"). Discogs lets an account add its own options to
// Media Condition and Sleeve Condition ("OK", "Needs Cleaning"), which name
// no grade, so the User says which grade each means
// (`PUT /api/collections/{id}/discogs/condition-mapping`, replaced whole).
// Where several options mean one grade, the User picks which is pushed.
// Options whose text names their grade are read as it and listed only.

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  EditCard,
  EditForm,
  Fact,
  Facts,
  FieldGroup,
  FixedFieldTable,
  Notice,
  RadioGroup,
  Row,
  Select,
  Skeleton,
  Stack,
  Subheading,
  Tag,
  Text,
  toast,
  ToneText,
} from "kumimono";
import { ClipboardCheck } from "lucide-react";
import { useState } from "react";

import type { Collection, DiscogsConditionMapping, DiscogsField, DiscogsFieldOption, SleeveCondition } from "@/client";
import {
  getDiscogsConditionMappingOptions,
  listDiscogsFieldsOptions,
  setDiscogsConditionMappingMutation,
} from "@/client/@tanstack/react-query.gen";
import { conditions } from "@/components/browse/search";
import { sleeveConditionNames, sleeveConditions } from "@/components/copy/input";
import { StaleNotice } from "@/components/stale-notice";
import { canEdit } from "@/lib/catalogue";
import { errorMessage } from "@/lib/format";
import { ifMatch, isStale } from "@/lib/revision";

type Role = "media_condition" | "sleeve_condition";

/** The two condition fields, Media first. */
export function conditionFields(fields: readonly DiscogsField[]): DiscogsField[] {
  return (["media_condition", "sleeve_condition"] as Role[]).flatMap((role) => fields.filter((f) => f.role === role));
}

/** An account's own option: one its text doesn't name a grade for, mapped or not. */
export function isOwn(option: DiscogsFieldOption): boolean {
  return option.condition == null || option.condition.mapped;
}

/** The account's own options not mapped to a grade yet, by field name. */
export function unmappedOptions(fields: readonly DiscogsField[]): { field: string; value: string }[] {
  return conditionFields(fields).flatMap((f) =>
    f.options.filter((o) => o.condition == null).map((o) => ({ field: f.name, value: o.value })),
  );
}

/** "Not graded" in the mapping is `null`; an option left out isn't mapped. */
const notGraded = "none";
type Grade = SleeveCondition | null;
/** Each own option's grade by `fieldId:value`; missing is not mapped. */
type Draft = { grades: Map<string, Grade>; pushed: Map<string, string> };

const optionKey = (fieldId: number, value: string) => `${fieldId}:${value}`;
const groupKey = (fieldId: number, grade: Grade) => `${fieldId}:${grade ?? notGraded}`;

function draftOf(mapping: DiscogsConditionMapping): Draft {
  return {
    grades: new Map((mapping.options ?? []).map((o) => [optionKey(o.field_id, o.value), o.grade ?? null])),
    pushed: new Map((mapping.pushed ?? []).map((p) => [groupKey(p.field_id, p.grade ?? null), p.value])),
  };
}

/** What each option of `field` means: its text's grade, or the draft's for an own option. */
function meanings(field: DiscogsField, grades: Map<string, Grade>): { value: string; grade: Grade | undefined }[] {
  return field.options.map((o) => ({
    value: o.value,
    grade: isOwn(o) ? grades.get(optionKey(field.id, o.value)) : (o.condition?.grade ?? null),
  }));
}

/** The grades of `field` that several options mean, with those options. */
function sharedGrades(field: DiscogsField, grades: Map<string, Grade>): Map<string, { grade: Grade; values: string[] }> {
  const groups = new Map<string, { grade: Grade; values: string[] }>();
  for (const { value, grade } of meanings(field, grades)) {
    if (grade === undefined) continue;
    const key = groupKey(field.id, grade);
    const group = groups.get(key) ?? { grade, values: [] };
    group.values.push(value);
    groups.set(key, group);
  }
  for (const [key, group] of groups) if (group.values.length < 2) groups.delete(key);
  return groups;
}

export function ConditionOptionsCard({ collection }: { collection: Collection }) {
  const fields = useQuery(listDiscogsFieldsOptions({ path: { id: collection.id } }));
  const condition = conditionFields(fields.data?.fields ?? []);
  const own = condition.flatMap((f) => f.options.filter(isOwn));
  const unmapped = unmappedOptions(fields.data?.fields ?? []);
  const owner = collection.discogs_username ?? "the account";
  return (
    <EditCard
      icon={ClipboardCheck}
      title="Condition options"
      description={`What ${owner}'s own options mean`}
      // One the User may only see shows what the options mean (#416).
      editor={
        own.length > 0 && canEdit(collection)
          ? (close) => <Editor collection={collection} fields={condition} close={close} />
          : undefined
      }
    >
      {fields.isPending ? (
        <Loading />
      ) : fields.isError ? (
        <Text tone="danger">{errorMessage(fields.error)}</Text>
      ) : own.length === 0 ? (
        <Text size="small" muted>
          Every option of {owner}'s Media Condition and Sleeve Condition names its grade, so there is nothing to map.
        </Text>
      ) : (
        <>
          {unmapped.length > 0 && (
            <Notice tone="warning">
              {unmapped.length === 1
                ? `1 ${unmapped[0].field} option isn't mapped yet.`
                : new Set(unmapped.map((o) => o.field)).size === 1
                  ? `${unmapped.length} ${unmapped[0].field} options aren't mapped yet.`
                  : `${unmapped.length} options aren't mapped yet.`}{" "}
              The import leaves those Conditions empty, and a grade they would mean can't be pushed.
            </Notice>
          )}
          {condition.map((field) => (
            <FieldOptions key={field.id} field={field} />
          ))}
          <Text size="small" muted>
            Options that name their grade, such as “Very Good Plus (VG+)”, are read as that grade.
          </Text>
        </>
      )}
    </EditCard>
  );
}

function Loading() {
  return (
    <Stack>
      <Skeleton width="2/3" />
      <Skeleton width="1/2" />
    </Stack>
  );
}

/** A field's own options and the grade each means. */
function FieldOptions({ field }: { field: DiscogsField }) {
  const options = field.options.filter(isOwn);
  if (options.length === 0) return null;
  const mapped = options.flatMap((o): [string, Grade][] =>
    o.condition ? [[optionKey(field.id, o.value), o.condition.grade ?? null]] : [],
  );
  const shared = sharedGrades(field, new Map(mapped));
  return (
    <Stack>
      <Subheading>{field.name}</Subheading>
      <Facts>
        {options.map((option) => (
          <Fact key={option.value} label={option.value}>
            {option.condition == null ? (
              <ToneText tone="warning">Not mapped</ToneText>
            ) : (
              <Row>
                {option.condition.grade ? (
                  <Tag mono={isGrade(option.condition.grade)}>{option.condition.grade}</Tag>
                ) : (
                  <ToneText tone="neutral">Not graded</ToneText>
                )}
                {option.pushed && shared.has(groupKey(field.id, option.condition.grade ?? null)) && (
                  <Text size="small" muted>
                    Pushed as this
                  </Text>
                )}
              </Row>
            )}
          </Fact>
        ))}
      </Facts>
    </Stack>
  );
}

/** Whether a sleeve's condition is one of the grades, not Generic or No Cover. */
function isGrade(condition: SleeveCondition): boolean {
  return (conditions as readonly string[]).includes(condition);
}

function Editor({
  collection,
  fields,
  close,
}: {
  collection: Collection;
  fields: DiscogsField[];
  close: () => void;
}) {
  const mapping = useQuery(getDiscogsConditionMappingOptions({ path: { id: collection.id } }));
  if (!mapping.isSuccess) {
    return (
      <EditForm onSubmit={() => undefined} dirty={false}>
        {mapping.isError ? <Notice tone="danger">{errorMessage(mapping.error)}</Notice> : <Loading />}
      </EditForm>
    );
  }
  return (
    <MappingForm
      collection={collection}
      fields={fields}
      initial={draftOf(mapping.data)}
      revision={mapping.data.revision}
      close={close}
    />
  );
}

function MappingForm({
  collection,
  fields,
  initial,
  revision: opened,
  close,
}: {
  collection: Collection;
  fields: DiscogsField[];
  initial: Draft;
  revision: number;
  close: () => void;
}) {
  const [draft, setDraft] = useState<Draft>(initial);
  // The mapping's revision the edit started from: a save from it is refused
  // if anyone saved the mapping meanwhile (#283). Reload moves it on to
  // theirs, keeping the draft.
  const [revision, setRevision] = useState(opened);
  const queryClient = useQueryClient();
  const [touched, setTouched] = useState(false);
  const save = useMutation({
    ...setDiscogsConditionMappingMutation(),
    onSuccess: () => {
      toast.success("Condition options saved", {
        description: "Run the import again to fill in the Conditions it left empty.",
      });
      close();
    },
  });
  const own = fields.flatMap((f) => f.options.filter(isOwn).map((o) => ({ field: f, option: o })));
  const left = own.filter(({ field, option }) => !draft.grades.has(optionKey(field.id, option.value))).length;
  const readOnly = fields.flatMap((f) => f.options.filter((o) => !isOwn(o)).map((o) => o.value));

  const setGrade = (field: DiscogsField, value: string, grade: Grade | undefined) => {
    setTouched(true);
    setDraft((d) => {
      const grades = new Map(d.grades);
      if (grade === undefined) grades.delete(optionKey(field.id, value));
      else grades.set(optionKey(field.id, value), grade);
      return { ...d, grades };
    });
  };
  const setPushed = (key: string, value: string) => {
    setTouched(true);
    setDraft((d) => ({ ...d, pushed: new Map(d.pushed).set(key, value) }));
  };

  const reload = async () => {
    const fresh = await queryClient.fetchQuery({
      ...getDiscogsConditionMappingOptions({ path: { id: collection.id } }),
      staleTime: 0,
    });
    setRevision(fresh.revision);
    save.reset();
  };

  const body = (): DiscogsConditionMapping => {
    const options = own.flatMap(({ field, option }) => {
      const key = optionKey(field.id, option.value);
      return draft.grades.has(key) ? [{ field_id: field.id, value: option.value, grade: draft.grades.get(key) ?? null }] : [];
    });
    const pushed = fields.flatMap((field) =>
      [...sharedGrades(field, draft.grades)].map(([key, group]) => ({
        field_id: field.id,
        grade: group.grade,
        value: draft.pushed.get(key) && group.values.includes(draft.pushed.get(key)!) ? draft.pushed.get(key)! : group.values[0],
      })),
    );
    return { options, pushed };
  };

  const stale = isStale(save.error);
  return (
    <EditForm
      dirty={touched}
      hold={stale}
      busy={save.isPending}
      status={left === 0 ? "Every option mapped" : left === 1 ? "1 option to map" : `${left} options to map`}
      notice={save.isError && !stale ? <Notice tone="danger">{errorMessage(save.error)}</Notice> : undefined}
      onSubmit={() => save.mutate({ path: { id: collection.id }, headers: ifMatch(revision), body: body() })}
    >
      {stale && <StaleNotice what="condition mapping" onReload={reload} />}
      <Text size="small" muted>
        Discogs lets an account add its own options to Media Condition and Sleeve Condition. Say which grade each one
        means, so the import can read it and a Copy's grade can be pushed back.
      </Text>
      {fields.map((field) => {
        const options = field.options.filter(isOwn);
        if (options.length === 0) return null;
        return (
          <FieldGroup key={field.id} title={field.name}>
            <FixedFieldTable
              label={field.name}
              heading="Option"
              rows={options}
              rowKey={(option) => option.value}
              rowTitle={(option) => option.value}
              columns={[
                {
                  label: "Grade",
                  field: (option) => (
                    <GradeSelect
                      sleeve={field.role === "sleeve_condition"}
                      value={draft.grades.get(optionKey(field.id, option.value))}
                      onChange={(next) => setGrade(field, option.value, next)}
                    />
                  ),
                },
              ]}
            />
            {[...sharedGrades(field, draft.grades)].map(([key, { grade, values }]) => (
              <RadioGroup
                key={key}
                label={`${grade ?? "Not graded"} is pushed as`}
                hint={`${values.map((v) => `“${v}”`).join(" and ")} all mean ${grade ?? "not graded"}. A Copy graded so is pushed as the one picked.`}
                options={values.map((value) => ({ value, label: value }))}
                value={values.includes(draft.pushed.get(key)!) ? draft.pushed.get(key)! : values[0]}
                onValueChange={(value) => setPushed(key, value)}
              />
            ))}
          </FieldGroup>
        );
      })}
      {readOnly.length > 0 && (
        <Stack>
          <Subheading>Read from their text, not editable</Subheading>
          <Text size="small" muted>
            {[...new Set(readOnly)].join(" · ")}
          </Text>
        </Stack>
      )}
    </EditForm>
  );
}

/** A grade, "Not graded", or not mapped yet ("Choose a grade"). Sleeves also get Generic and No Cover. */
function GradeSelect({
  sleeve,
  value,
  onChange,
}: {
  sleeve: boolean;
  value: Grade | undefined;
  onChange: (value: Grade | undefined) => void;
}) {
  const grades = sleeve ? sleeveConditions : conditions;
  return (
    <Select
      options={[
        { value: notGraded, label: "Not graded" },
        ...grades.map((grade) => ({ value: grade, label: grade, detail: sleeveConditionNames[grade] })),
      ]}
      value={value === undefined ? undefined : (value ?? notGraded)}
      onValueChange={(v) => onChange(v === undefined ? undefined : v === notGraded ? null : (v as SleeveCondition))}
      placeholder="Choose a grade"
    />
  );
}
