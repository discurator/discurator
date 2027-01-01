// One icon, one meaning (#1415): an icon is in the app only once the tables
// under "Icons" in docs/agents/web-design.md say what it means. The rule reads
// them, and counts a Kit icon's name (`icon="retry"`) as the Lucide icon that
// the Kit draws for it.

import { readFileSync } from "node:fs";

import { lucide } from "kumimono/icons/lucide";
import * as lucideIcons from "lucide-react";

const page = new URL("../docs/agents/web-design.md", import.meta.url);
const where = "the tables under Icons in docs/agents/web-design.md";

/**
 * What `name` draws. Lucide has several names for some icons (`TriangleAlert`
 * is `AlertTriangle` too), all of them the same component. An icon the app
 * draws itself has only its name.
 */
const drawing = (name) => lucideIcons[name] ?? name;

/** What the tables' icons draw. One that is there twice has two meanings, which is an error. */
function iconsIn(markdown) {
  const section = markdown.split(/^(?=## )/m).find((part) => part.startsWith("## Icons\n")) ?? "";
  const names = [...section.matchAll(/^\| `([\w-]+)`/gm)].map(([, name]) => name);
  const drawn = names.map(drawing);
  const twice = names.filter((_, i) => drawn.indexOf(drawn[i]) !== i);
  if (names.length === 0) throw new Error(`No icons found in ${where}.`);
  if (twice.length > 0) throw new Error(`${twice.join(", ")}: more than once in ${where}. One icon has one meaning.`);
  return new Set(drawn);
}

/** What the package has besides icons. */
const others = new Set(["createLucideIcon", "LucideIcon", "LucideProps"]);

/** The Kit's icon names, with what each draws. */
const kitIcons = new Map(Object.entries(lucide.icons));

/** The prop or property that `node` is the value of, or one of the values of: `icon={open ? "close" : "log"}`. */
function givenTo(node) {
  let at = node.parent;
  while (["ConditionalExpression", "LogicalExpression", "JSXExpressionContainer", "TSAsExpression"].includes(at.type)) at = at.parent;
  if (at.type === "JSXAttribute") return at.name.name;
  if (at.type === "Property") return at.key.name;
  return undefined;
}

const rule = {
  meta: {
    type: "problem",
    schema: [],
    messages: {
      unknown: `{{name}} isn't in ${where}. Use the icon that has this meaning there, or add a row for a new one.`,
      named: `Import icons by their names, so that each can be found in ${where}.`,
    },
  },
  create(context) {
    const icons = iconsIn(readFileSync(page, "utf8"));
    const check = (node, name, drawn = drawing(name)) => {
      if (!icons.has(drawn)) context.report({ node, messageId: "unknown", data: { name } });
    };
    return {
      ImportDeclaration(node) {
        const from = node.source.value;
        if (from !== "lucide-react" && !from.startsWith("lucide-react/")) return;
        for (const specifier of node.specifiers) {
          if (from !== "lucide-react" || specifier.type !== "ImportSpecifier") {
            context.report({ node: specifier, messageId: "named" });
          } else if (!others.has(specifier.imported.name)) {
            check(specifier, specifier.imported.name);
          }
        }
      },
      // One the app draws itself, by the name it gives it.
      "CallExpression[callee.name='createLucideIcon']"(node) {
        check(node, node.arguments[0]?.value ?? "An icon without a name");
      },
      Literal(node) {
        if (!kitIcons.has(node.value) || !/icon$/i.test(givenTo(node) ?? "")) return;
        check(node, `The Kit's "${node.value}"`, kitIcons.get(node.value));
      },
    };
  },
};

export default { rules: { "in-the-table": rule } };
