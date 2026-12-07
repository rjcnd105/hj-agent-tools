import { type App, FuzzySuggestModal, Modal, Setting, type TFile } from "obsidian";
import type { SelectionCapture, SelectionOptions } from "./controller";
import { extractLinks, stripMarkers } from "./markdown";
import type { PresetPlan } from "./presets";
import { SECTION } from "./session";
import type { VoiceContextSettings } from "./settings";
import { availableTemplates, resolveTemplate } from "./templates";

export class FilePicker extends FuzzySuggestModal<TFile> {
	constructor(
		app: App,
		private readonly files: TFile[],
		placeholder: string,
		private readonly onPick: (file: TFile) => void,
		private readonly label: (file: TFile) => string = (file) => file.basename,
	) {
		super(app);
		this.setPlaceholder(placeholder);
	}

	override getItems() {
		return this.files;
	}

	override getItemText(file: TFile) {
		return this.label(file);
	}

	override onChooseItem(file: TFile) {
		this.onPick(file);
	}
}

export type PresetChoice = "cancel" | "save" | "retranscribe";

/** Shows what the agent judged. Buttons appear only for what can actually happen. */
export function presetDecisionModal(app: App, reason: string, recommended: boolean, plan: PresetPlan, audioCount: number): Promise<PresetChoice> {
	return new Promise((resolve) => {
		const modal = new Modal(app);
		let choice: PresetChoice = "cancel";
		const pick = (next: PresetChoice) => {
			choice = next;
			modal.close();
		};
		const { contentEl } = modal;
		modal.setTitle("받아쓰기 프리셋 판단");
		contentEl.createEl("p", { text: `프리셋: ${plan.target.name}${plan.isNew ? " (새로 만듦)" : ""}` });
		if (reason) contentEl.createEl("p", { text: reason });
		if (plan.added.length) contentEl.createEl("p", { text: `추가: ${plan.added.join(", ")}` });
		if (plan.removed.length) contentEl.createEl("p", { text: `삭제: ${plan.removed.join(", ")}` });
		if (audioCount) {
			contentEl.createEl("p", { text: `다시 받아쓰기: ${recommended ? "권장" : "권장하지 않음"}` });
			contentEl.createEl("p", {
				text: `오디오 ${audioCount}개를 이 프리셋으로 다시 보내므로 받아쓰기 요금이 듭니다. 받아쓴 글 전체가 바뀌고, 이전 글은 세션 노트의 '${SECTION.previousTranscript}'에 남습니다. 정리는 '정리 다시 쓰기'로 따로 갱신합니다.`,
			});
		}
		const buttons = new Setting(contentEl).addButton((b) => b.setButtonText("취소").onClick(() => modal.close()));
		if (plan.isNew || plan.added.length || plan.removed.length) buttons.addButton((b) => b.setButtonText("프리셋만 저장").onClick(() => pick("save")));
		if (audioCount) {
			buttons.addButton((b) => {
				b.setButtonText("다시 받아쓰기").onClick(() => pick("retranscribe"));
				if (recommended) b.setCta();
			});
		}
		modal.onClose = () => resolve(choice);
		modal.open();
	});
}

export function summarizeSelectionModal(app: App, capture: SelectionCapture, settings: VoiceContextSettings, large: boolean): Promise<SelectionOptions | null> {
	return new Promise((resolve) => {
		const modal = new Modal(app);
		const { contentEl } = modal;
		const { file, text, bytes, replaceProblem } = capture;
		const templates = availableTemplates(settings);
		let template = resolveTemplate(settings, "selection");
		let output: SelectionOptions["output"] = replaceProblem ? "below" : settings.selectionOutput;
		let expandLinks = settings.selectionExpandLinks;
		let choice: SelectionOptions | null = null;
		modal.setTitle("선택 영역 정리");
		contentEl.addClass("vc-selection-modal");
		const form = contentEl.createEl("form");
		form.createDiv({ cls: "vc-sel-meta", text: `[[${file.basename}]] · ${text.length.toLocaleString("ko-KR")}자` });
		if (large) form.createDiv({ cls: ["vc-sel-meta", "is-large"], text: `선택 영역이 큽니다(약 ${Math.round(bytes / 1024)}KB). 전체를 정리 모델로 보냅니다.` });
		form.createDiv({ cls: "vc-sel-preview", text: text.slice(0, 500) });

		new Setting(form).setName("템플릿").addDropdown((dropdown) => {
			for (const item of templates) dropdown.addOption(item.id, item.name);
			dropdown.selectEl.setAttr("aria-label", "템플릿");
			dropdown.setValue(template.id).onChange((id) => {
				template = templates.find((item) => item.id === id) ?? template;
			});
		});
		const placement = new Setting(form).setName("넣을 위치");
		if (replaceProblem) placement.setDesc(`${replaceProblem === "marker" ? "녹음 정리 블록" : "속성"}이 포함되어 있어 바꿀 수 없습니다.`);
		placement.addDropdown((dropdown) => {
			dropdown.selectEl.setAttr("aria-label", "넣을 위치");
			dropdown.addOption("below", "선택 영역 아래에 넣기").addOption("replace", "선택 영역을 바꾸기")
				.setValue(output).setDisabled(Boolean(replaceProblem)).onChange((value) => { output = value === "replace" ? "replace" : "below"; });
		});
		const { internal, urls } = extractLinks(stripMarkers(text));
		const links = [internal.length ? `노트 링크 ${internal.length}개` : "", settings.includeExternalUrls && urls.length ? `웹 링크 ${urls.length}개` : ""].filter(Boolean);
		if (links.length) {
			new Setting(form).setName("링크 본문 참고").setDesc(`${links.join(", ")}의 본문을 함께 보냅니다.`)
				.addToggle((toggle) => toggle.setTooltip("링크 본문 참고").setValue(expandLinks).onChange((value) => { expandLinks = value; }));
		}
		const request = form.createEl("textarea", {
			attr: { rows: "2", "aria-label": "이번만 적용할 지시", placeholder: "이번만 적용할 지시 (선택). 예: 표로, 3줄 이내" },
		});
		request.addEventListener("keydown", (event) => {
			if (event.key === "Enter" && (event.metaKey || event.ctrlKey) && !event.isComposing) {
				event.preventDefault();
				form.requestSubmit();
			}
		});
		const buttons = new Setting(form).addButton((button) => {
			button.buttonEl.type = "button";
			button.setButtonText("취소").onClick(() => modal.close());
		});
		buttons.addButton((button) => {
			button.setButtonText("정리").setCta();
			const submit = button.buttonEl;
			submit.type = "submit";
			submit.autofocus = true;
			modal.onOpen = () => {
				submit.ownerDocument.defaultView?.requestAnimationFrame(() => {
					if (submit.isConnected) submit.focus();
				});
			};
		});
		form.addEventListener("submit", (event) => {
			event.preventDefault();
			choice = { template, output, expandLinks, request: request.value };
			modal.close();
		});
		modal.onClose = () => resolve(choice);
		modal.open();
	});
}

export function confirmModal(app: App, message: string, cta: string): Promise<boolean> {
	return new Promise((resolve) => {
		const modal = new Modal(app);
		let confirmed = false;
		modal.setTitle("Voice Context");
		modal.contentEl.createEl("p", { text: message });
		new Setting(modal.contentEl)
			.addButton((b) => b.setButtonText("취소").onClick(() => modal.close()))
			.addButton((b) =>
				b
					.setButtonText(cta)
					.setWarning()
					.onClick(() => {
						confirmed = true;
						modal.close();
					}),
			);
		modal.onClose = () => resolve(confirmed);
		modal.open();
	});
}
