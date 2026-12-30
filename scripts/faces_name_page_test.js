// SPDX-License-Identifier: Apache-2.0
// Runs the review page script headlessly with a tiny DOM stub and synthetic data.
"use strict";
const fs = require("fs");
const vm = require("vm");
const html = fs.readFileSync(process.argv[2], "utf8");
const script = html.split("<script>")[1].split("<\/script>")[0];
let failures = 0;
function check(name, ok, detail) {
  console.log((ok ? "PASS" : "FAIL") + " page: " + name + (detail ? ": " + detail : ""));
  if (!ok) failures++;
}
function el(id) {
  return { id, value: "", checked: false, innerHTML: "", textContent: "", files: [], onclick: null, onchange: null, oninput: null,
    querySelector: () => el("x"), querySelectorAll: () => [], appendChild: () => {}, parentNode: null };
}
const elements = {};
const store = {};
const ctx = {
  console,
  document: {
    getElementById: (id) => (elements[id] = elements[id] || el(id)),
    querySelectorAll: () => [],
    createElement: () => el("a"),
  },
  localStorage: { getItem: (k) => (k in store ? store[k] : null), setItem: (k, v) => { store[k] = v; } },
  Blob: function () {}, URL: { createObjectURL: () => "" }, alert: () => {}, setTimeout: (f) => f(),
};
vm.createContext(ctx);
vm.runInContext(script, ctx);
const api = vm.runInContext("({DATA, suggestions, searchRoster, rosterLabel, confirmChoice, exportLabels, state})", ctx);
const ids = api.DATA.units.map((u) => u.id);
check("page data loaded", ids.length > 0, ids.join(","));
check("no suggestions before any confirmation", Object.keys(api.suggestions()).length === 0);
const hits = api.searchRoster("alex sample");
check("roster search finds both people with the same name", hits.length === 2, hits.map(api.rosterLabel).join(" | "));
check("picker shows id and birth year", /#11 .*b\. 1990/.test(api.rosterLabel(hits[0])) && /#12 .*b\. 1985/.test(api.rosterLabel(hits[1])));
api.state.reviewer = "Reviewer A";
api.confirmChoice("2030-c001", { roster_id: "12" }, "picked");
const sug = api.suggestions();
check("confirming a group suggests the same person for the similar group in another year",
  sug["2031-c001"] && sug["2031-c001"].roster_id === "12", JSON.stringify(sug));
check("suggestion does not name a different person", !sug["2030-c002"] && !sug["2031-c002"]);
let out = api.exportLabels();
check("a suggestion is not exported until accepted", !out.labels.some((l) => l.unit === "2031-c001"));
api.confirmChoice("2031-c001", sug["2031-c001"], "accepted-suggestion");
out = api.exportLabels();
const acc = out.labels.find((l) => l.unit === "2031-c001");
check("accepted suggestion is exported as confirmed", acc && acc.status === "confirmed" && acc.roster_id === "12" && acc.confirmed_by === "Reviewer A");
check("labels carry the source hash and unit rows", out.source_sha256 === api.DATA.source_sha256 && out.units.every((u) => Array.isArray(u.faces)));
check("progress saved in localStorage", Object.keys(store).length === 1);
// A linked group that the reviewer excludes is not suggested the linked group's name.
const linked = api.DATA.entries.find((e) => e.length > 1 && e.some((i) => api.DATA.units[i].id === "2031-c001"));
check("similar group is linked", !!linked);
api.state.labels = {};
api.confirmChoice("2030-c001", { roster_id: "12" }, "picked");
api.state.excluded["2031-c001"] = true;
check("excluded linked group gets no suggestion from its link", !api.suggestions()["2031-c001"], JSON.stringify(api.suggestions()));
api.state.excluded["2031-c001"] = false;
// A person already present in the candidate's photo is never suggested, even if another confirmed unit of that person is similar.
const cand = api.DATA.units.findIndex((u) => u.id === "2031-c001");
const other = api.DATA.units.findIndex((u) => u.id === "2030-c002");
const savedPhotos = api.DATA.units[other].photos;
api.DATA.units[other].photos = api.DATA.units[cand].photos;
api.state.labels["2030-c002"] = { unit: "2030-c002", status: "confirmed", roster_id: "12", name: "" };
check("no suggestion for a person already in the same photo", !api.suggestions()["2031-c001"], JSON.stringify(api.suggestions()));
api.DATA.units[other].photos = savedPhotos;
process.exit(failures ? 1 : 0);
