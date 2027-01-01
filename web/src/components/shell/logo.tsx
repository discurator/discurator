import { Logo as KitLogo } from "kumimono";

import mark from "@/assets/mark.svg";
import markSmall from "@/assets/mark-small.svg";

/**
 * Discurator's mark (#637, #638). It keeps its own colours whatever the
 * accent (web-design.md, "The mark and the icons"). `small` is the drawing for
 * 20–32 px; the full one is for 40 px and up. Their viewBoxes are square and
 * cut to the drawing (#727), flush with its left edge: the small one keeps
 * the Lucide icons' 2-unit margin, so at 20 px it lines up with the nav's
 * icons. The SVGs are copies of the icon's source: they aren't edited here.
 * The Kit part it's given to sizes it.
 */
export function Logo({ small = false }: { small?: boolean }) {
  return <KitLogo src={small ? markSmall : mark} />;
}
