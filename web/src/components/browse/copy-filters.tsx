// Browse's filters as Kumimono `ListToolbar` sections (#1057). Every change
// goes straight to the URL. Those the Releases have too are in
// `filter-sections.tsx`. Condition is built from Kit controls, and
// Location is an option tree with "Include the Locations inside" under it.

import { CheckboxRow, FilterGroup, FilterRange, type ListFilter, type Option, Select } from "kumimono";

import type { Condition, CopySummary } from "@/client";
import type { useCollections, useLocations } from "@/lib/catalogue";
import type { Scope } from "@/lib/scope";
import { useUserNames } from "@/lib/user-names";

import {
  collectionFilter,
  formatFilter,
  genreFilter,
  holdingsFilter,
  releaseTypeFilter,
  within,
  yearFilter,
} from "./filter-sections";
import { conditionPicked } from "./picked";
import { copyKindNames, copyKinds, hasHoldingsFilter, hasRipFilter, type RipState, ripStateNames, ripStates } from "./rips";
import { type BrowseSearch, conditionNames, conditions, type SleeveOnly } from "./search";

/** What Copies' filters need (`useCopyFilters`). */
type CopyFilterProps = {
  search: BrowseSearch;
  update: (patch: Partial<BrowseSearch>) => void;
  scope: Scope;
  summary?: CopySummary;
  collections: ReturnType<typeof useCollections>;
  /** Left out in a Location's Copies, which have no Location filter (#1228). */
  locations?: ReturnType<typeof useLocations>;
  /** How many of the Copies each Collection has, in a list of only some of them. */
  collectionCounts?: Map<number, number>;
};

/** The filter field over a list of Copies. */
export const copyFilterField = {
  label: "Filter Copies",
  placeholder: "Filter titles, Artists, Labels, catalogue numbers…",
};

/** The Location section's choice for Copies without one. */
const unplaced = "none";

const gradeOptions = conditions.map((grade) => ({ value: grade, label: grade, detail: conditionNames[grade] }));

const rank = (grade: Condition) => conditions.length - conditions.indexOf(grade);

export function useCopyFilters({
  search,
  update,
  scope,
  summary,
  collections,
  locations,
  collectionCounts,
}: CopyFilterProps): ListFilter[] {
  const { nameOf } = useUserNames();
  const filters: ListFilter[] = [];

  if (scope === "all") {
    filters.push(collectionFilter({ search, update, collections, counts: collectionCounts, nameOf }));
  }

  filters.push({
    id: "kind",
    type: "multiple",
    label: "Kind",
    options: copyKinds.map((kind) => ({ value: kind, label: copyKindNames[kind] })),
    value: search.kind ?? [],
    onValueChange: (value) => update({ kind: within(copyKinds, value) }),
  });

  if (locations) filters.push(locationFilter({ search, update, locations }));
  filters.push({
    id: "condition",
    type: "custom",
    label: "Condition",
    picked: conditionPicked(search),
    onClear: () =>
      update({
        media_min: undefined,
        media_max: undefined,
        ungraded: undefined,
        sleeve_min: undefined,
        sleeve_max: undefined,
        sleeve: undefined,
      }),
    children: (
      <>
        <FilterGroup label="Media">
          <GradeRange
            label="Media"
            min={search.media_min}
            max={search.media_max}
            disabled={!!search.ungraded}
            onChange={(min, max) => update({ media_min: min, media_max: max })}
          />
          <CheckboxRow
            label="Only Copies not graded"
            checked={!!search.ungraded}
            onCheckedChange={(on) => update({ ungraded: on ? true : undefined, media_min: undefined, media_max: undefined })}
          />
        </FilterGroup>
        <FilterGroup label="Sleeve">
          <GradeRange
            label="Sleeve"
            min={search.sleeve_min}
            max={search.sleeve_max}
            onChange={(min, max) => update({ sleeve_min: min, sleeve_max: max })}
          />
          {(["Generic", "No Cover"] as SleeveOnly[]).map((value) => (
            <CheckboxRow
              key={value}
              label={value}
              checked={search.sleeve?.includes(value) ?? false}
              onCheckedChange={(on) =>
                update({ sleeve: on ? [...(search.sleeve ?? []), value] : (search.sleeve ?? []).filter((s) => s !== value) })
              }
            />
          ))}
        </FilterGroup>
      </>
    ),
  });

  if (hasRipFilter(summary)) {
    filters.push({
      id: "rip",
      type: "multiple",
      label: "Rip state",
      options: ripStates.map((state) => ({ value: state, label: ripStateNames[state] })),
      value: search.rip ?? [],
      onValueChange: (value) => update({ rip: within<RipState>(ripStates, value) }),
    });
  }

  if (hasHoldingsFilter(summary)) filters.push(holdingsFilter({ search, update }));

  filters.push(
    formatFilter({ search, update }),
    releaseTypeFilter({ search, update }),
    genreFilter({ search, update, summary }),
    yearFilter({ search, update, summary }),
  );

  return filters;
}

function locationFilter({
  search,
  update,
  locations,
}: Pick<CopyFilterProps, "search" | "update"> & { locations: ReturnType<typeof useLocations> }): ListFilter {
  const locationOptions: Option[] = [
    { value: unplaced, label: "Without Location" },
    ...(locations.data ?? []).map((location) => ({
      value: String(location.id),
      label: location.name,
      keywords: location.path,
      count: search.sub === false ? location.copy_count : location.total_copy_count,
      depth: location.path.length - 1,
    })),
  ];
  const locationValue = search.unplaced ? [unplaced] : (search.location ?? []).map(String);
  return {
    id: "location",
    type: "multiple",
    label: "Location",
    options: locationOptions,
    value: locationValue,
    // Without Location and the Locations exclude each other.
    onValueChange: (value) => {
      const added = value.find((picked) => !locationValue.includes(picked));
      if (added === unplaced) update({ unplaced: true, location: undefined });
      else update({ unplaced: undefined, location: value.filter((v) => v !== unplaced).map(Number) });
    },
    empty: "No Location has that name.",
    footer: (
      <CheckboxRow
        label="Include the Locations inside"
        checked={search.sub !== false}
        onCheckedChange={(on) => update({ sub: on ? undefined : false })}
      />
    ),
  };
}

/** From one grade to another, best first; either end may be open. */
function GradeRange({
  label,
  min,
  max,
  disabled,
  onChange,
}: {
  label: string;
  min?: Condition;
  max?: Condition;
  disabled?: boolean;
  onChange: (min?: Condition, max?: Condition) => void;
}) {
  return (
    <FilterRange
      from={
        <Select
          label={`${label} at least`}
          hideLabel
          mono
          placeholder="Any"
          options={gradeOptions}
          value={min}
          disabled={disabled}
          onValueChange={(value) => {
            const grade = value as Condition | undefined;
            onChange(grade, max && grade && rank(grade) > rank(max) ? grade : max);
          }}
        />
      }
      to={
        <Select
          label={`${label} at most`}
          hideLabel
          mono
          placeholder="Any"
          options={gradeOptions}
          value={max}
          disabled={disabled}
          onValueChange={(value) => {
            const grade = value as Condition | undefined;
            onChange(min && grade && rank(grade) < rank(min) ? grade : min, grade);
          }}
        />
      }
    />
  );
}
