export default {
  mod: "hj-artifacts",
  title: "보고서",
  icon: "mods/workspace-chrome/archive.svg",
  file: "config.json",
  fields: [
    { key: "store", type: "text", default: "", label: "저장 폴더", placeholder: "/path/to/artifacts",
      description: "ADE가 보고서를 발행하는 로컬 폴더입니다." },
    { key: "cli", type: "text", default: "~/.local/bin/ade", label: "CLI 경로", placeholder: "~/.local/bin/ade",
      description: "ade 실행 파일의 절대 경로 또는 홈 디렉터리 기준 경로입니다." },
    { key: "readingFlow", type: "select", default: "scroll", label: "읽기 방식", options: [
      { value: "scroll", label: "이어 읽기" }, { value: "step", label: "한 절씩 읽기" },
    ] },
    { key: "decisionBadge", type: "bool", default: true, label: "요청함 배지",
      description: "Dock에 미루지 않은 열린 항목 수를 표시합니다." },
    { key: "decisionToast", type: "bool", default: true, label: "새 결정 알림",
      description: "답을 기다리는 결정이 생기면 알립니다." },
    { key: "readingRuler", type: "bool", default: false, label: "읽기 가이드",
      description: "포인터가 가리키는 문단이나 행에만 배경을 표시합니다." },
  ],
};
