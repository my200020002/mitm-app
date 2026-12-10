// Issue triage: gives a new issue its type and platform labels from what it says, also one filed
// through the API, which no issue form touches.
//
// - Type: from the form it follows, else from a `fix:`, `feat:` or `docs:` title. A type already
//   set is kept.
// - Platform labels: the platforms chosen in the form, or named at the start of the title.
//   "Windows" at the start of a sentence may mean windows, so a title counts only in the forms
//   below.
// - Documentation and question forms get their label too.
// - An issue that follows no form is labelled `needs triage`, unless a maintainer or a bot filed it.
//
// Anything unclear is left for a maintainer. Labels are only added, and no comment is posted.

// The first heading of each form, and of earlier ones, which tools still copy.
const FORMS = [
  { heading: /^### (Bug description|What happened)/m, type: "Bug" },
  { heading: /^### (Use case|What you are building)/m, type: "Feature" },
  { heading: /^### Page or item/m, type: "Task", label: "documentation" },
  { heading: /^### Question/m, type: "Task", label: "question" },
];

const TITLES = [
  [/^(fix|bug)(\(.+?\))?!?:/i, "Bug"],
  [/^feat(\(.+?\))?!?:/i, "Feature"],
  [/^(docs|perf|refactor|chore)(\(.+?\))?!?:/i, "Task"],
];

// Each platform's name in the form's field, and how a title starts when it is about it.
const PLATFORMS = [
  ["windows", /Windows/, /^(\[windows\]|windows\s*([:：]|上|下|1[01]\b)|(on|in) windows\b)/i],
  ["macos", /macOS/, /^(\[macos\]|((on|in) )?macos\b)/i],
  ["linux", /Linux/, /^(\[linux\]|((on|in) )?(linux|wayland|x11)\b)/i],
  ["android", /Android/, /^(\[android\]|((on|in) )?android\b)/i],
  ["ios", /\biOS\b/, /^(\[ios\]|((on|in) )?ios\b)/i],
  ["web", /\bWeb\b/, /^(\[web\]|\[wasm\]|wasm\b|in (the |a )?browser\b)/i],
];

// The answer under a form's heading; "" without the heading.
const answer = (body, heading) => {
  const part = body.split(/^### /m).find((section) => section.startsWith(heading));
  return part ? part.slice(part.indexOf("\n") + 1).trim() : "";
};

module.exports = async ({ github, context, core }) => {
  const { owner, repo } = context.repo;
  const issue = context.payload.issue;
  const body = issue.body ?? "";
  const form = FORMS.find(({ heading }) => heading.test(body));
  const type = form?.type ?? TITLES.find(([title]) => title.test(issue.title))?.[1];

  if (type && !issue.type) {
    const { data } = await github.rest.issues.update({ owner, repo, issue_number: issue.number, type });
    // A token that may not set types has the change dropped without an error.
    if (data.type?.name !== type) core.warning(`The type ${type} was not set.`);
  }

  // Forms bind only the web page, so this is how a maintainer sees what came past them.
  const outside = !["OWNER", "MEMBER", "COLLABORATOR"].includes(issue.author_association);
  const unfiled = !form && outside && issue.user.type !== "Bot" && "needs triage";

  // "All platforms" names none; the earlier single "Platform" field said where a problem was seen.
  const field = answer(body, "Platforms");
  // Tags before the platform, such as "[提案]", do not count.
  const title = issue.title.replace(/^\s*\[(?!windows|macos|linux|android|ios|web|wasm)[^\]]*\]\s*/i, "");
  const platforms = PLATFORMS.filter(([, named, starts]) => named.test(field) || starts.test(title));
  const labels = [form?.label, unfiled, ...platforms.map(([name]) => `platform: ${name}`)]
    .filter((label) => label && !issue.labels.some((had) => had.name === label));
  if (labels.length) {
    await github.rest.issues.addLabels({ owner, repo, issue_number: issue.number, labels });
  }
};
