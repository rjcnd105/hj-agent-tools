import { describe, expect, test } from "bun:test";
import {
	CREATE_RULES,
	DEFAULT_TEMPLATES,
	FORMAT_RULES,
	LEGACY_DEFAULT_SUMMARY_PROMPT,
	RECORDING_RULES,
	SELECTION_RULES,
	UPDATE_RULES,
	availableTemplates,
	buildInstructions,
	migrateSettings,
	resolveTemplate,
	type SummaryTemplate,
} from "../src/templates";

const [compact, meeting, actions, tidy] = DEFAULT_TEMPLATES;

function expectSavedSettingsStable(result: ReturnType<typeof migrateSettings>) {
	const reloaded = migrateSettings(JSON.parse(JSON.stringify(result.settings)));
	expect(reloaded).toEqual({ settings: result.settings, changed: false, migratedLegacy: false });
}

describe("migrateSettings", () => {
	test("a new install gets all four templates and separate defaults without a migration", () => {
		const result = migrateSettings(null);
		expect(result.settings.summaryTemplates.map(({ id }) => id)).toEqual(["compact", "meeting", "actions", "tidy"]);
		expect(result.settings.summaryTemplates).toEqual([...DEFAULT_TEMPLATES]);
		expect(result.settings.summaryTemplates[0]).not.toBe(compact);
		expect(result.settings.recordingTemplate).toBe("meeting");
		expect(result.settings.selectionTemplate).toBe("compact");
		expect(result.settings.selectionOutput).toBe("below");
		expect(result.settings.selectionExpandLinks).toBe(false);
		expect(result.changed).toBe(false);
		expect(result.migratedLegacy).toBe(false);
		expectSavedSettingsStable(result);
	});

	test.each([undefined, " \t\n ", LEGACY_DEFAULT_SUMMARY_PROMPT, `\n ${LEGACY_DEFAULT_SUMMARY_PROMPT.replace(/\s+/g, " \r\n\t")} `])(
		"uses the new defaults for a missing, blank, or whitespace-equivalent old prompt",
		(summaryPrompt) => {
			const result = migrateSettings({ summaryPrompt, segmentMinutes: 7 });
			expect(result.settings).not.toHaveProperty("summaryPrompt");
			expect(result.settings.segmentMinutes).toBe(7);
			expect(result.settings.summaryTemplates).toEqual([...DEFAULT_TEMPLATES]);
			expect(result.settings.recordingTemplate).toBe("meeting");
			expect(result.changed).toBe(true);
			expect(result.migratedLegacy).toBe(false);
			expectSavedSettingsStable(result);
		},
	);

	test("moves a customized old prompt verbatim and only signals its first migration", () => {
		const summaryPrompt = "  수치와 결론 먼저.\n  원문을 따름.\n";
		const result = migrateSettings({ summaryTemplates: "not an array", summaryPrompt });
		expect(result.settings).not.toHaveProperty("summaryPrompt");
		expect(result.settings.summaryTemplates).toEqual([
			{ id: "legacy", name: "내 정리 프롬프트", instructions: summaryPrompt, format: "" },
			...DEFAULT_TEMPLATES,
		]);
		expect(result.settings.recordingTemplate).toBe("legacy");
		expect(result.settings.selectionTemplate).toBe("compact");
		expect(result.changed).toBe(true);
		expect(result.migratedLegacy).toBe(true);
		expectSavedSettingsStable(result);
	});

	test("preserves existing edits, choices, and an intentionally empty list when an old prompt reappears", () => {
		const edited = { ...meeting, instructions: "결정 두 줄만" };
		for (const summaryTemplates of [[edited], []]) {
			const raw = { summaryTemplates, recordingTemplate: "deleted", selectionTemplate: "meeting", selectionOutput: "replace", selectionExpandLinks: true };
			const result = migrateSettings({ ...raw, summaryPrompt: "되살아난 프롬프트" });
			expect(result.settings).toMatchObject(raw);
			expect(result.settings).not.toHaveProperty("summaryPrompt");
			expect(result.changed).toBe(true);
			expect(result.migratedLegacy).toBe(false);
			expectSavedSettingsStable(result);
		}
	});

	test("cleans broken templates and repairs duplicate ids without stealing another template's id", () => {
		const result = migrateSettings({
			summaryTemplates: [
				null,
				{ id: 1, name: "깨짐" },
				{ id: "bad", name: false },
				{ id: "custom", name: "첫째" },
				{ id: "custom", name: "둘째", instructions: 1, format: null },
				{ id: "custom-2", name: "셋째", instructions: "지침", format: "형식" },
			],
			recordingTemplate: "custom",
			selectionTemplate: "custom-2",
		});
		const templates = result.settings.summaryTemplates;
		expect(templates).toHaveLength(3);
		expect(templates[0]).toEqual({ id: "custom", name: "첫째", instructions: "", format: "" });
		expect(templates[1]).toMatchObject({ name: "둘째", instructions: "", format: "" });
		expect(new Set(templates.map(({ id }) => id)).size).toBe(3);
		expect(resolveTemplate(result.settings, "selection")).toEqual({ id: "custom-2", name: "셋째", instructions: "지침", format: "형식" });
		expect(result.changed).toBe(true);
		expect(result.migratedLegacy).toBe(false);
		expectSavedSettingsStable(result);
	});
});

describe("template selection", () => {
	test("resolves each source separately and uses the first item for a missing id without rewriting it", () => {
		const settings = { summaryTemplates: [tidy, meeting, actions], recordingTemplate: "actions", selectionTemplate: "gone" };
		expect(availableTemplates(settings)).toEqual(settings.summaryTemplates);
		expect(resolveTemplate(settings, "recording")).toBe(actions);
		expect(resolveTemplate(settings, "selection")).toBe(tidy);
		expect(settings.selectionTemplate).toBe("gone");
	});

	test("an empty list offers only compact for both sources", () => {
		const settings = { summaryTemplates: [], recordingTemplate: "meeting", selectionTemplate: "missing" };
		expect(availableTemplates(settings)).toEqual([compact]);
		expect(resolveTemplate(settings, "recording")).toBe(compact);
		expect(resolveTemplate(settings, "selection")).toBe(compact);
	});
});

describe("buildInstructions", () => {
	test("recording create puts the template first, then the common, input, and mode rules", () => {
		const rules = buildInstructions({ template: meeting, source: "recording", mode: "create" });
		expect(rules).toBe([meeting.instructions, `형식:\n<format>\n${meeting.format}\n</format>`, FORMAT_RULES, RECORDING_RULES, CREATE_RULES].join("\n\n"));
		expect(rules).toContain("전체 15줄 이내");
		expect(rules).toContain("개조식으로 끝냅니다");
		expect(rules).toContain("<transcript>");
		expect(rules).not.toContain("<request>");
	});

	test("recording update omits the template format block and follows the existing style", () => {
		const rules = buildInstructions({ template: meeting, source: "recording", mode: "update" });
		expect(rules).toBe([meeting.instructions, FORMAT_RULES, RECORDING_RULES, UPDATE_RULES].join("\n\n"));
		expect(rules).not.toContain("</format>");
		expect(rules).not.toContain(meeting.format);
		expect(rules).toContain("새로 넣는 줄은 기존 정리의 구조, 말투, 밀도를 따릅니다.");
	});

	test("selection create includes the one-off request rule and compact length limits", () => {
		const rules = buildInstructions({ template: compact, source: "selection", mode: "create" });
		expect(rules).toBe([compact.instructions, `형식:\n<format>\n${compact.format}\n</format>`, FORMAT_RULES, SELECTION_RULES, CREATE_RULES].join("\n\n"));
		expect(rules).toContain("<request>가 있으면 이번 한 번의 요청");
		expect(rules).toContain("불릿 3~7개");
		expect(rules).toContain("80자를 넘기지 않습니다");
	});

	test("skips blank template fields and trims nonblank fields", () => {
		const template: SummaryTemplate = { id: "custom", name: "직접 작성", instructions: "  지침\n", format: " \n " };
		const rules = buildInstructions({ template, source: "selection", mode: "create" });
		expect(rules).toBe(["지침", FORMAT_RULES, SELECTION_RULES, CREATE_RULES].join("\n\n"));
		expect(buildInstructions({ template: { ...template, instructions: " " }, source: "selection", mode: "create" })).toBe(
			[FORMAT_RULES, SELECTION_RULES, CREATE_RULES].join("\n\n"),
		);
	});

	test("template content does not resemble an internal stub discriminator", () => {
		for (const template of DEFAULT_TEMPLATES) {
			for (const source of ["recording", "selection"] as const) {
				for (const mode of ["create", "update"] as const) {
					expect(buildInstructions({ template, source, mode })).not.toMatch(/insertions|phraseList/);
				}
			}
		}
	});
});
