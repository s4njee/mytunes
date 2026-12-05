import { For, Show } from "solid-js";
import type { PlaylistEdit_Deserialize } from "../bindings";

export type SmartDefinition = Extract<PlaylistEdit_Deserialize, { kind: "save_smart" }>["rules"];
type Rule = SmartDefinition["rule"];
type Filter = Extract<Rule, { kind: "compare" }>;
type Group = Extract<Rule, { kind: "group" }>;
type Comparison = Filter["test"];
type Operator = Comparison["op"];
type Column = Filter["column"];
type ColumnType = "text" | "number" | "date" | "check";
type Limit = NonNullable<SmartDefinition["limit"]>;

const columns: readonly [Column, string, ColumnType][] = [
  ["title", "Name", "text"],
  ["artist", "Artist", "text"],
  ["album", "Album", "text"],
  ["album_artist", "Album Artist", "text"],
  ["genre", "Genre", "text"],
  ["composer", "Composer", "text"],
  ["year", "Year", "number"],
  ["track_number", "Track number", "number"],
  ["rating", "Rating (stars)", "number"],
  ["play_count", "Plays", "number"],
  ["last_played", "Last played", "date"],
  ["date_added", "Date added", "date"],
  ["duration", "Time (milliseconds)", "number"],
  ["size", "Size (bytes)", "number"],
  ["kind", "Kind (codec)", "text"],
  ["checked", "Include in sync", "check"],
];

const operators: Record<ColumnType, readonly [Operator, string][]> = {
  text: [
    ["is", "is"],
    ["contains", "contains"],
    ["starts_with", "starts with"],
  ],
  check: [["is", "is"]],
  number: [
    ["is", "is"],
    ["greater_than", "is greater than"],
    ["less_than", "is less than"],
    ["in_range", "is in the range"],
  ],
  date: [
    ["is", "is on"],
    ["greater_than", "is after"],
    ["less_than", "is before"],
    ["in_range", "is in the range"],
    ["in_last_days", "is in the last"],
  ],
};

const sortOrders: readonly [SmartDefinition["order"], string][] = [
  ["name", "Name"],
  ["random", "Random"],
  ["most_played", "Most played"],
  ["least_recently_played", "Least recently played"],
  ["highest_rated", "Highest rated"],
  ["most_recently_played", "Most recently played"],
  ["most_recently_added", "Most recently added"],
];

const columnType = (column: Column) => columns.find(([entry]) => entry === column)?.[2] ?? "text";
const blankRule = (): Filter => ({
  kind: "compare",
  column: "title",
  test: { op: "contains", value: "" },
});
const blankGroup = (): Group => ({ kind: "group", mode: "all", rules: [blankRule()] });

export function newSmartDefinition(): SmartDefinition {
  return { rule: blankGroup(), limit: null, order: "name", live: true };
}

function initialTest(op: Operator, type: ColumnType): Comparison {
  const value =
    type === "date" ? new Date(`${new Date().toISOString().slice(0, 10)}T00:00:00Z`).getTime() : 0;
  switch (op) {
    case "is":
      return { op, value: type === "text" ? "" : value };
    case "contains":
    case "starts_with":
      return { op, value: "" };
    case "greater_than":
    case "less_than":
      return { op, value };
    case "in_range":
      return { op, lower: value, upper: value };
    case "in_last_days":
      return { op, days: 30 };
  }
}

function dateLabel(value: number) {
  const date = new Date(value);
  return Number.isFinite(date.getTime()) ? date.toISOString().slice(0, 10) : "";
}

function NumberField(props: {
  label: string;
  date?: boolean;
  min?: number;
  integer?: boolean;
  value: number | null;
  onValue: (n: number) => void;
}) {
  return (
    <input
      aria-label={props.label}
      type={props.date ? "date" : "number"}
      step={props.integer ? 1 : "any"}
      min={props.min}
      required
      value={
        props.value === null || !Number.isFinite(props.value)
          ? ""
          : props.date
            ? dateLabel(props.value)
            : String(props.value)
      }
      onInput={(event) => props.onValue(event.currentTarget.valueAsNumber)}
    />
  );
}

function FilterEditor(props: { rule: Filter; change: (rule: Filter) => void }) {
  const type = () => columnType(props.rule.column);
  const changeTest = (test: Comparison) => props.change({ ...props.rule, test });
  const rule = () => props.rule.test;
  return (
    <div class="smart-comparison">
      <select
        aria-label="Rule column"
        value={props.rule.column}
        onChange={(event) => {
          const column = event.currentTarget.value as Column;
          const next = columnType(column);
          props.change({
            kind: "compare",
            column,
            test: initialTest(operators[next][0]?.[0] ?? "is", next),
          });
        }}
      >
        <For each={columns}>{([key, label]) => <option value={key}>{label}</option>}</For>
      </select>
      <select
        aria-label="Comparison"
        value={rule().op}
        onChange={(event) => changeTest(initialTest(event.currentTarget.value as Operator, type()))}
      >
        <For each={operators[type()]}>{([op, label]) => <option value={op}>{label}</option>}</For>
      </select>
      <Show when={type() === "text"}>
        <input
          aria-label="Rule value"
          required
          value={(rule() as { value?: string }).value ?? ""}
          onInput={(event) => {
            const value = event.currentTarget.value;
            const op = rule().op;
            if (op === "is" || op === "contains" || op === "starts_with") changeTest({ op, value });
          }}
        />
      </Show>
      <Show when={type() === "check"}>
        <select
          aria-label="Rule value"
          value={String((rule() as { value?: number }).value ?? 0)}
          onChange={(event) => changeTest({ op: "is", value: Number(event.currentTarget.value) })}
        >
          <option value="0">Unchecked</option>
          <option value="1">Checked</option>
        </select>
      </Show>
      <Show when={type() === "number" || type() === "date"}>
        <Show when={rule().op === "in_range"}>
          <NumberField
            label="From"
            date={type() === "date"}
            value={(rule() as Extract<Comparison, { op: "in_range" }>).lower}
            onValue={(lower) => {
              const current = rule();
              if (current.op === "in_range") changeTest({ ...current, lower });
            }}
          />
          <NumberField
            label="To"
            date={type() === "date"}
            value={(rule() as Extract<Comparison, { op: "in_range" }>).upper}
            onValue={(upper) => {
              const current = rule();
              if (current.op === "in_range") changeTest({ ...current, upper });
            }}
          />
        </Show>
        <Show when={rule().op === "in_last_days"}>
          <NumberField
            label="Days"
            integer
            min={1}
            value={(rule() as Extract<Comparison, { op: "in_last_days" }>).days}
            onValue={(days) => changeTest({ op: "in_last_days", days })}
          />
        </Show>
        <Show when={rule().op !== "in_range" && rule().op !== "in_last_days"}>
          <NumberField
            label="Rule value"
            date={type() === "date"}
            value={(rule() as { value?: number }).value ?? 0}
            onValue={(value) => {
              const op = rule().op;
              if (op === "is" || op === "greater_than" || op === "less_than")
                changeTest({ op, value });
            }}
          />
        </Show>
      </Show>
    </div>
  );
}

function RuleTree(props: { rule: Rule; change: (rule: Rule) => void; depth: number }) {
  const group = () => props.rule as Group;
  const update = (index: number, rule: Rule) => {
    const current = group();
    props.change({
      ...current,
      rules: current.rules.map((entry, position) => (position === index ? rule : entry)),
    });
  };
  return (
    <Show
      when={props.rule.kind === "group"}
      fallback={<FilterEditor rule={props.rule as Filter} change={props.change} />}
    >
      <fieldset class="smart-group">
        <legend>{props.depth ? "Rule group" : "Match songs"}</legend>
        <label class="smart-inline">
          Match
          <select
            value={group().mode}
            onChange={(event) =>
              props.change({
                ...group(),
                mode: event.currentTarget.value === "any" ? "any" : "all",
              })
            }
          >
            <option value="all">All rules</option>
            <option value="any">Any rule</option>
          </select>
        </label>
        <For each={group().rules.map((_, index) => index)}>
          {(index) => (
            <div class="smart-rule">
              <Show when={group().rules[index]}>
                {(entry) => (
                  <RuleTree
                    rule={entry()}
                    depth={props.depth + 1}
                    change={(rule) => update(index, rule)}
                  />
                )}
              </Show>
              <button
                type="button"
                onClick={() =>
                  props.change({
                    ...group(),
                    rules: group().rules.filter((_, position) => position !== index),
                  })
                }
              >
                Remove
              </button>
            </div>
          )}
        </For>
        <div class="smart-rule-actions">
          <button
            type="button"
            onClick={() => props.change({ ...group(), rules: [...group().rules, blankRule()] })}
          >
            Add rule
          </button>
          <button
            type="button"
            disabled={props.depth >= 7}
            onClick={() => props.change({ ...group(), rules: [...group().rules, blankGroup()] })}
          >
            Add group
          </button>
        </div>
      </fieldset>
    </Show>
  );
}

export function SmartRules(props: {
  definition: SmartDefinition;
  change: (rules: SmartDefinition) => void;
}) {
  const patch = (value: Partial<SmartDefinition>) =>
    props.change({ ...props.definition, ...value });
  return (
    <div class="smart-rules">
      <RuleTree rule={props.definition.rule} depth={0} change={(rule) => patch({ rule })} />
      <div class="smart-policy">
        <label class="smart-inline">
          Limit to
          <select
            value={props.definition.limit?.unit ?? "none"}
            onChange={(event) => {
              const unit = event.currentTarget.value as Limit["unit"] | "none";
              patch({
                limit:
                  unit === "none" ? null : { unit, amount: props.definition.limit?.amount || 25 },
              });
            }}
          >
            <option value="none">No limit</option>
            <option value="items">Items</option>
            <option value="minutes">Minutes</option>
            <option value="gigabytes">GB</option>
          </select>
        </label>
        <Show when={props.definition.limit}>
          {(limit) => (
            <NumberField
              label="Limit amount"
              min={limit().unit === "items" ? 1 : 0.01}
              integer={limit().unit === "items"}
              value={limit().amount}
              onValue={(amount) => patch({ limit: { ...limit(), amount } })}
            />
          )}
        </Show>
        <label class="smart-inline">
          Selected by
          <select
            value={props.definition.order}
            onChange={(event) =>
              patch({ order: event.currentTarget.value as SmartDefinition["order"] })
            }
          >
            <For each={sortOrders}>
              {([order, label]) => <option value={order}>{label}</option>}
            </For>
          </select>
        </label>
        <label class="smart-inline">
          <input
            type="checkbox"
            checked={props.definition.live}
            onChange={(event) => patch({ live: event.currentTarget.checked })}
          />
          Live updating
        </label>
      </div>
    </div>
  );
}
