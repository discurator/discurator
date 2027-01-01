// A Release's country: an ISO 3166-1 alpha-2 code, or one of MusicBrainz's
// own (XW worldwide, XE Europe, and the old SU, YU, CS, XC, XG). Names come
// from the browser (`Intl.DisplayNames`), in English like the rest of the UI.

const iso = (
  "AD AE AF AG AI AL AM AO AQ AR AS AT AU AW AX AZ BA BB BD BE BF BG BH BI BJ BL BM BN BO BQ BR BS BT BV BW BY BZ " +
  "CA CC CD CF CG CH CI CK CL CM CN CO CR CU CV CW CX CY CZ DE DJ DK DM DO DZ EC EE EG EH ER ES ET FI FJ FK FM FO FR " +
  "GA GB GD GE GF GG GH GI GL GM GN GP GQ GR GS GT GU GW GY HK HM HN HR HT HU ID IE IL IM IN IO IQ IR IS IT JE JM JO JP " +
  "KE KG KH KI KM KN KP KR KW KY KZ LA LB LC LI LK LR LS LT LU LV LY MA MC MD ME MF MG MH MK ML MM MN MO MP MQ MR MS MT " +
  "MU MV MW MX MY MZ NA NC NE NF NG NI NL NO NP NR NU NZ OM PA PE PF PG PH PK PL PM PN PR PS PT PW PY QA RE RO RS RU RW " +
  "SA SB SC SD SE SG SH SI SJ SK SL SM SN SO SR SS ST SV SX SY SZ TC TD TF TG TH TJ TK TL TM TN TO TR TT TV TW TZ UA UG " +
  "UM US UY UZ VA VC VE VG VI VN VU WF WS YE YT ZA ZM ZW"
).split(" ");

const own: Record<string, string> = {
  XW: "Worldwide",
  XE: "Europe",
  XC: "Czechoslovakia",
  XG: "East Germany",
  SU: "Soviet Union",
  YU: "Yugoslavia",
  CS: "Serbia and Montenegro",
};

let names: Intl.DisplayNames | undefined;
try {
  names = new Intl.DisplayNames(["en"], { type: "region" });
} catch {
  names = undefined;
}

/** A country's name, or its code when the browser doesn't know it. */
export function countryName(code: string | null | undefined): string | undefined {
  if (!code) return undefined;
  const upper = code.toUpperCase();
  return own[upper] ?? names?.of(upper) ?? upper;
}

export type Country = { code: string; name: string };

/** Every country a Release can have, by name, worldwide and Europe first. */
export const countries: Country[] = [
  { code: "XW", name: own.XW },
  { code: "XE", name: own.XE },
  ...[...iso, "XC", "XG", "SU", "YU", "CS"]
    .map((code) => ({ code, name: countryName(code) ?? code }))
    .sort((a, b) => a.name.localeCompare(b.name)),
];
