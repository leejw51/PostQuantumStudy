//! Interface text in English, Korean and Cantonese.
//!
//! Only text written by this page is translated. What the MCP server sends
//! (tool results, demo steps, the Markdown documents) stays in English.

/// Languages, in the column order of [`DICT`].
pub const LANGS: [(&str, &str); 3] = [("en", "English"), ("ko", "한국어"), ("yue", "廣東話")];

/// Index into [`LANGS`] for a browser language tag such as `ko-KR`.
/// Cantonese is chosen for `yue` and for Chinese as used in Hong Kong and
/// Macau; other Chinese locales get English, since Cantonese text would be
/// the wrong language for them.
pub fn match_tag(tag: &str) -> Option<usize> {
    let tag = tag.trim().to_ascii_lowercase().replace('_', "-");
    let mut parts = tag.split('-');
    let primary = parts.next().unwrap_or_default();
    let rest: Vec<&str> = parts.collect();
    match primary {
        "en" => Some(0),
        "ko" => Some(1),
        "yue" => Some(2),
        "zh" if rest.iter().any(|p| matches!(*p, "hk" | "mo" | "yue")) => Some(2),
        _ => None,
    }
}

/// Pick a language: an explicit choice first (URL, then saved preference),
/// then the browser's languages in order, then English.
pub fn detect(explicit: &[Option<String>], browser: &[String]) -> usize {
    explicit
        .iter()
        .flatten()
        .find_map(|code| LANGS.iter().position(|(id, _)| id == code))
        .or_else(|| browser.iter().find_map(|tag| match_tag(tag)))
        .unwrap_or(0)
}

/// Text for `key` in language `lang`; the key itself if it is unknown.
pub fn text(lang: usize, key: &str) -> &'static str {
    DICT.iter()
        .find(|row| row.0 == key)
        .map(|row| match lang {
            1 => row.2,
            2 => row.3,
            _ => row.1,
        })
        .unwrap_or("")
}

/// (key, English, Korean, Cantonese)
pub const DICT: &[(&str, &str, &str, &str)] = &[
    // navigation
    ("tagline", "post-quantum MCP test console", "양자내성 MCP 테스트 콘솔", "後量子 MCP 測試控制台"),
    ("nav.overview", "Quick Start", "빠른 시작", "快速開始"),
    ("nav.menu", "Menu: all pages", "메뉴: 모든 페이지", "選單：全部頁面"),
    ("tab.more", "More", "더보기", "更多"),
    ("tab.learn", "Learn", "배우기", "學習"),
    ("tab.attack", "Attack", "공격", "攻擊"),
    ("sheet.settings", "Connection and display", "연결과 화면", "連線同顯示"),
    ("sheet.done", "Done", "완료", "完成"),
    ("sheet.pages", "All pages", "모든 페이지", "全部頁面"),
    ("c.notrun", "not run yet", "아직 실행 안 함", "未試過"),
    ("c.last", "last run", "마지막 실행", "上次結果"),
    ("ov.live", "Live status", "실시간 상태", "即時狀態"),
    ("theme.dark", "Dark", "어둡게", "深色"),
    ("theme.light", "Light", "밝게", "淺色"),
    ("nav.wallets", "Wallets", "지갑", "錢包"),
    ("nav.sign", "Sign & verify", "서명과 검증", "簽署同驗證"),
    ("nav.envelope", "Hybrid envelope", "하이브리드 봉투", "混合信封"),
    ("nav.crack", "Break the assumptions", "가정 깨 보기", "拆解假設"),
    ("nav.docs", "Spec & docs", "명세와 문서", "規格同文件"),
    ("nav.usecase", "Best use case", "대표 활용 사례", "最佳用例"),
    ("nav.inspector", "MCP inspector", "MCP 인스펙터", "MCP 檢視器"),
    ("nav.selftest", "Self-test", "자가 점검", "自我測試"),
    // header
    ("hdr.transport", "Transport", "전송 방식", "傳輸方式"),
    ("hdr.wallet", "Wallet", "지갑", "錢包"),
    ("hdr.language", "Language", "언어", "語言"),
    ("opt.pq", "pq · hybrid post-quantum channel (TCP)", "pq · 하이브리드 양자내성 채널 (TCP)", "pq · 混合後量子通道（TCP）"),
    ("opt.http", "http · Streamable HTTP (plaintext)", "http · Streamable HTTP (평문)", "http · Streamable HTTP（明文）"),
    ("opt.stdio", "stdio · child process (plaintext pipe)", "stdio · 자식 프로세스 (평문 파이프)", "stdio · 子程序（明文管道）"),
    ("badge.pq", "post-quantum in transit", "전송 구간 양자내성", "傳輸過程抗量子"),
    ("badge.http", "plaintext HTTP on loopback", "루프백 평문 HTTP", "本機明文 HTTP"),
    ("badge.stdio", "plaintext local pipe", "로컬 평문 파이프", "本機明文管道"),
    ("badge.plain", "plaintext", "평문", "明文"),
    ("none", "(none yet)", "(아직 없음)", "（未有）"),
    // overview
    ("ov.title", "A post-quantum channel for MCP", "MCP를 위한 양자내성 채널", "畀 MCP 用嘅後量子通道"),
    ("ov.lead", "An MCP server whose remote transport needs both X25519 and ML-KEM-768 to be broken, with a wallet that signs with ML-DSA. This console drives it over all three transports.", "원격 전송 방식을 뚫으려면 X25519와 ML-KEM-768을 둘 다 깨야 하는 MCP 서버이고, ML-DSA로 서명하는 지갑이 들어 있습니다. 이 콘솔은 세 가지 전송 방식 모두로 이 서버를 다룹니다.", "呢個 MCP 伺服器嘅遠端傳輸方式，要同時破解 X25519 同 ML-KEM-768 先至攻得入，另外有個用 ML-DSA 簽署嘅錢包。呢個控制台會用齊三種傳輸方式去操作佢。"),
    ("ov.note", "Study project. Browser → this backend → MCP server. Only the pq transport is quantum-safe in transit; stdio and HTTP are plaintext. The wallet address looks like an EVM address but is an ML-DSA-87 key hash: it cannot sign chain transactions and funds sent to it are lost.", "학습용 프로젝트입니다. 브라우저 → 이 백엔드 → MCP 서버 순서로 연결됩니다. 전송 구간이 양자에 안전한 것은 pq 방식뿐이고 stdio와 HTTP는 평문입니다. 지갑 주소는 EVM 주소처럼 보이지만 ML-DSA-87 키의 해시라서 체인 거래에 서명할 수 없고, 이 주소로 보낸 자금은 되찾을 수 없습니다.", "呢個係學習用嘅項目。瀏覽器 → 呢個後端 → MCP 伺服器。傳輸過程抗量子嘅只得 pq 一種；stdio 同 HTTP 都係明文。錢包地址睇落似 EVM 地址，其實係 ML-DSA-87 鑰匙嘅雜湊：簽唔到鏈上交易，轉過去嘅資金會冇咗。"),
    ("ov.backend", "Backend and transports", "백엔드와 전송 방식", "後端同傳輸方式"),
    ("ov.info", "pq_info over the selected transport", "선택한 전송 방식으로 pq_info 호출", "用揀咗嘅傳輸方式呼叫 pq_info"),
    ("ov.info.btn", "Call pq_info", "pq_info 호출", "呼叫 pq_info"),
    ("ov.chain", "Layer 1 note", "레이어 1 메모", "Layer 1 備註"),
    ("ov.chain.btn", "Call chain_note", "chain_note 호출", "呼叫 chain_note"),
    ("th.transport", "Transport", "전송 방식", "傳輸方式"),
    ("th.target", "Target", "대상", "目標"),
    ("th.transit", "In transit", "전송 구간", "傳輸過程"),
    ("loading", "loading…", "불러오는 중…", "載入緊…"),
    ("datadir", "Data directory: {0}", "데이터 폴더: {0}", "數據資料夾：{0}"),
    ("serverkey", "server key {0}", "서버 키 {0}", "伺服器鑰匙 {0}"),
    // wallets
    ("w.create", "Create a random wallet", "무작위 지갑 만들기", "開一個隨機錢包"),
    ("w.label", "Label (optional)", "이름 (선택)", "名稱（可以唔填）"),
    ("w.create.btn", "Create random wallet", "무작위 지갑 만들기", "開隨機錢包"),
    ("w.list", "Saved wallets", "저장된 지갑", "已儲存嘅錢包"),
    ("w.refresh", "Refresh", "새로 고침", "重新整理"),
    ("w.mnemonic", "Exported mnemonic (secret)", "내보낸 니모닉 (비밀)", "匯出咗嘅助記詞（機密）"),
    ("w.mnemonic.warn", "Anyone who sees these words controls every wallet of this mnemonic. Clear them when you are done.", "이 단어들을 본 사람은 이 니모닉의 모든 지갑을 마음대로 쓸 수 있습니다. 다 쓰면 지우세요.", "睇到呢啲字嘅人就控制到呢組助記詞嘅所有錢包。用完記得清除。"),
    ("w.show", "Show", "보기", "顯示"),
    ("w.hide", "Hide", "숨기기", "隱藏"),
    ("w.clear", "Clear", "지우기", "清除"),
    ("w.cleared", "The exported mnemonic was cleared from this page.", "내보낸 니모닉을 이 페이지에서 지웠습니다.", "已經喺呢頁清除匯出咗嘅助記詞。"),
    ("w.exported", "Exported the mnemonic of {0}. It is hidden below until you press Show.", "{0}의 니모닉을 내보냈습니다. “보기”를 누를 때까지 아래에 가려져 있습니다.", "已匯出 {0} 嘅助記詞。喺下面遮住咗，撳「顯示」先會見到。"),
    ("w.delete.confirm", "Confirm delete", "삭제 확인", "確認刪除"),
    ("w.delete.arm", "Press “Confirm delete” within a few seconds to delete {0}. This cannot be undone.", "{0} 지갑을 삭제하려면 몇 초 안에 “삭제 확인”을 누르세요. 되돌릴 수 없습니다.", "幾秒內撳「確認刪除」就會刪除 {0}。刪咗就冇得返轉頭。"),
    ("w.th.actions", "Actions", "작업", "操作"),
    ("w.import", "Import", "가져오기", "匯入"),
    ("w.random", "Random mnemonic", "무작위 니모닉", "隨機助記詞"),
    ("w.random.hint", "Fills in 24 new words made from the operating system's random generator. Nothing is saved until you press Import; press Show to read them and write them down first.", "운영체제의 난수 생성기로 만든 새 24단어를 채워 넣습니다. 가져오기를 누르기 전에는 아무것도 저장되지 않습니다. 먼저 보기를 눌러 단어를 확인하고 적어 두세요.", "填入用作業系統隨機數產生器整出嚟嘅 24 個新字。未撳匯入之前乜都唔會儲存；撳顯示睇清楚啲字，抄低先。"),
    ("w.random.done", "24 new words from the operating system's random generator are in the field (hidden).", "운영체제 난수 생성기로 만든 새 24단어를 입력란에 넣었습니다 (가려짐).", "已經將作業系統隨機數產生器整出嚟嘅 24 個新字填入欄位（已隱藏）。"),
    ("w.import.words", "24-word mnemonic", "24단어 니모닉", "24 個字嘅助記詞"),
    ("w.th.label", "Label", "이름", "名稱"),
    ("w.th.address", "Address", "주소", "地址"),
    ("w.th.created", "Created", "생성 시각", "建立時間"),
    ("w.use", "Use", "사용", "用呢個"),
    ("w.export", "Export", "내보내기", "匯出"),
    ("w.delete", "Delete", "삭제", "刪除"),
    ("w.empty", "No wallets yet. Create one above.", "아직 지갑이 없습니다. 위에서 하나 만드세요.", "未有錢包，喺上面開一個啦。"),
    ("w.created", "Created {0} ({1}). Public key {2} bytes. The mnemonic stayed on the server.", "{0} ({1}) 지갑을 만들었습니다. 공개 키 {2}바이트. 니모닉은 서버 밖으로 나오지 않았습니다.", "開好咗 {0}（{1}）。公鑰 {2} 位元組。助記詞留喺伺服器度。"),
    ("w.using", "Using {0}", "{0} 사용 중", "用緊 {0}"),
    ("w.deleted", "Deleted {0}", "{0} 삭제됨", "刪除咗 {0}"),
    ("w.imported", "Imported {0}", "{0} 가져옴", "匯入咗 {0}"),
    ("w.need", "create a wallet first (Wallets page)", "먼저 지갑을 만드세요 (지갑 페이지)", "請先開個錢包（錢包頁）"),
    ("w.in", "in {0}", "위치: {0}", "位置：{0}"),
    // sign
    ("s.title", "Sign & verify (ML-DSA-87)", "서명과 검증 (ML-DSA-87)", "簽署同驗證（ML-DSA-87）"),
    ("s.step1", "1 · Sign with the selected wallet", "1 · 선택한 지갑으로 서명", "1 · 用揀咗嘅錢包簽署"),
    ("s.message", "Message", "메시지", "訊息"),
    ("s.sign.btn", "Sign message", "메시지 서명", "簽署訊息"),
    ("s.step2", "2 · Verify", "2 · 검증", "2 · 驗證"),
    ("s.hint", "Edit anything below (one letter of the message, one hex digit of the signature, the address) and verify again to see it fail. ML-DSA has no key recovery: the verifier needs the public key and checks that it hashes to the address.", "아래 값을 아무거나 바꾼 뒤(메시지 한 글자, 서명의 16진수 한 자리, 주소) 다시 검증하면 실패합니다. ML-DSA는 서명에서 공개 키를 복구할 수 없어서, 검증자는 공개 키를 받아 그 해시가 주소와 맞는지 확인합니다.", "改下面任何一樣（訊息一個字、簽名一個十六進位數字、地址），再驗證就會失敗。ML-DSA 冇得由簽名還原公鑰：驗證嗰邊要有公鑰，仲要核對佢嘅雜湊係咪等於地址。"),
    ("s.address", "Claimed address", "주장하는 주소", "聲稱嘅地址"),
    ("s.pubkey", "Public key (hex, 2592 bytes)", "공개 키 (16진수, 2592바이트)", "公鑰（十六進位，2592 位元組）"),
    ("s.signature", "Signature (hex, 4627 bytes)", "서명 (16진수, 4627바이트)", "簽名（十六進位，4627 位元組）"),
    ("s.verify.btn", "Verify", "검증", "驗證"),
    ("s.tamper.msg", "Tamper: change the message", "변조: 메시지 바꾸기", "竄改：改訊息"),
    ("s.tamper.sig", "Tamper: flip a signature digit", "변조: 서명 한 자리 바꾸기", "竄改：改簽名一個數字"),
    ("s.signed", "{0}-byte ML-DSA-87 signature by {1}", "{1}의 ML-DSA-87 서명, {0}바이트", "{1} 嘅 ML-DSA-87 簽名，{0} 位元組"),
    ("s.time", "signed in {0} ms on the server", "서버에서 {0} ms 만에 서명", "伺服器用咗 {0} ms 簽署"),
    ("s.result", "signature {0} · address {1} (public key hashes to {2})", "서명 {0} · 주소 {1} (공개 키 해시: {2})", "簽名{0} · 地址{1}（公鑰雜湊係 {2}）"),
    ("s.valid", "VALID", "유효", "有效"),
    ("s.invalid", "INVALID", "무효", "無效"),
    ("s.match", "matches", "일치", "吻合"),
    ("s.nomatch", "does NOT match", "불일치", "唔吻合"),
    // envelope
    ("e.title", "Hybrid envelope (secp256k1 ECDH + ML-KEM-1024)", "하이브리드 봉투 (secp256k1 ECDH + ML-KEM-1024)", "混合信封（secp256k1 ECDH + ML-KEM-1024）"),
    ("e.hint", "Encrypts a secret to a wallet. The key is derived from both shared secrets, so the envelope holds unless both ECDH and ML-KEM are broken.", "비밀 값을 특정 지갑 앞으로 암호화합니다. 키를 두 공유 비밀에서 함께 유도하므로 ECDH와 ML-KEM이 둘 다 깨지지 않는 한 봉투는 안전합니다.", "將一個秘密加密畀某個錢包。條鑰匙係由兩個共享秘密一齊推導出嚟，所以除非 ECDH 同 ML-KEM 兩樣都被破解，否則信封都守得住。"),
    ("e.recipient", "Recipient (wallet label, address, or hex encryption key). Defaults to the selected wallet", "받는 쪽 (지갑 이름, 주소 또는 16진수 암호화 키). 비워 두면 선택한 지갑", "收件人（錢包名稱、地址或者十六進位加密鑰匙）。唔填就用揀咗嘅錢包"),
    ("e.context", "Context (bound into the envelope)", "컨텍스트 (봉투에 묶임)", "上下文（綁定喺信封入面）"),
    ("e.secret", "Secret", "비밀 값", "秘密"),
    ("e.seal", "Seal", "봉인", "密封"),
    ("e.envelope", "Envelope (hex)", "봉투 (16진수)", "信封（十六進位）"),
    ("e.open", "Open with the selected wallet", "선택한 지갑으로 열기", "用揀咗嘅錢包打開"),
    ("e.sealed", "Sealed: {0} bytes ({1} bytes overhead)", "봉인 완료: {0}바이트 (오버헤드 {1}바이트)", "已密封：{0} 位元組（額外 {1} 位元組）"),
    ("e.opened", "Opened: {0}", "열림: {0}", "打開咗：{0}"),
    // crack
    ("c.title", "Break the security assumptions", "보안 가정을 일부러 깨 보기", "親手拆解啲安全假設"),
    ("c.lead", "Each demo plays the attacker against the real handshake and record code. Pick one, watch what the attacker sends, and read what the channel answered.", "각 데모는 실제 핸드셰이크와 레코드 코드를 상대로 공격자 역할을 합니다. 하나를 골라 공격자가 무엇을 보내고 채널이 어떻게 답했는지 확인하세요.", "每個示範都會扮攻擊者，對住真正嘅握手同記錄層程式碼出手。揀一個，睇下攻擊者傳送咗咩，再睇通道點樣回應。"),
    ("c.mode", "Target", "대상", "目標"),
    ("c.mode.live", "Live PQ listener (this backend is the attacker)", "실행 중인 PQ 리스너 (이 백엔드가 공격자)", "運行緊嘅 PQ 監聽器（呢個後端做攻擊者）"),
    ("c.mode.tool", "In-process, through the crack_run MCP tool", "프로세스 내부, crack_run MCP 도구로 실행", "程序內部，經 crack_run MCP 工具"),
    ("c.all", "Run all", "전부 실행", "全部執行"),
    ("c.note", "Step text comes from the server and is in English. Click a step to replay it in the view above.", "단계 설명은 서버가 보내는 내용이라 영어로 나옵니다. 단계를 누르면 위 화면에서 다시 재생됩니다.", "步驟文字係伺服器傳嚟嘅，所以係英文。撳一個步驟就會喺上面重播。"),
    ("c.table", "Assumptions table and encoding audit (SECURITY.md)", "가정 표와 인코딩 점검 (SECURITY.md)", "假設表同編碼審查（SECURITY.md）"),
    ("c.table.btn", "Open in Spec & docs", "명세와 문서에서 열기", "喺規格同文件度打開"),
    ("c.running", "running…", "실행 중…", "執行緊…"),
    ("c.defended", "DEFENDED", "방어됨", "已擋住"),
    ("c.notdefended", "NOT DEFENDED", "방어 실패", "擋唔住"),
    ("c.explained", "EXPLAINED, NOT EXECUTED", "설명만, 실행하지 않음", "只係解釋，冇執行"),
    ("c.summary", "{0} of {1} executed attacks were refused", "실행한 공격 {1}개 중 {0}개가 거부됨", "執行咗 {1} 個攻擊，其中 {0} 個被拒絕"),
    ("c.attack", "Attack.", "공격.", "攻擊。"),
    ("c.why", "Why.", "이유.", "原因。"),
    ("c.viz.idle", "Run a demo to see it here", "데모를 실행하면 여기에 표시됩니다", "執行一個示範就會喺度顯示"),
    ("c.viz.static", "3D view unavailable in this browser; the steps below show the same result", "이 브라우저에서는 3D 화면을 쓸 수 없습니다. 아래 단계에 같은 결과가 나옵니다", "呢個瀏覽器用唔到 3D 畫面；下面嘅步驟顯示同一個結果"),
    ("c.client", "client", "클라이언트", "客戶端"),
    ("c.server", "server", "서버", "伺服器"),
    ("c.attacker", "attacker", "공격자", "攻擊者"),
    ("d.downgrade", "Downgrade", "다운그레이드", "降級"),
    ("d.mitm", "Man in the middle", "중간자 공격", "中間人攻擊"),
    ("d.replay", "Replay", "재전송", "重放"),
    ("d.tamper", "Tamper", "변조", "竄改"),
    ("d.reorder", "Reorder", "순서 바꾸기", "調亂次序"),
    ("d.canonical", "Encoding edge cases", "인코딩 경계 사례", "編碼邊界個案"),
    ("hdr.theme", "Light or dark", "밝게 또는 어둡게", "淺色或者深色"),
    ("hdr.layout.side", "Menu at the side: switch to a menu along the top", "세로 메뉴(옆): 가로 메뉴(위)로 바꾸기", "側邊選單：轉做頂部橫向選單"),
    ("hdr.layout.top", "Menu along the top: switch to a menu at the side", "가로 메뉴(위): 세로 메뉴(옆)로 바꾸기", "頂部橫向選單：轉做側邊選單"),
    ("hdr.layout", "Menu at the side or along the top", "메뉴를 옆에 또는 위에", "選單放側邊或者頂部"),
    ("nav.why", "Why quantum-safe", "양자내성 원리", "點解抗量子"),
    ("ov.cta4", "Why it is quantum-safe", "왜 양자에 안전한가", "點解抗量子"),
    ("y.title", "Why it resists a quantum computer", "왜 양자컴퓨터에 버티는가", "點解頂得住量子電腦"),
    ("y.lead", "The hard problem underneath, with numbers you can change, and what the ml-kem and ml-dsa crates do with it.", "바탕이 되는 어려운 문제를 숫자를 바꿔 가며 보고, ml-kem과 ml-dsa 크레이트가 그것으로 무엇을 하는지 알아봅니다.", "用可以改嘅數字睇底層嗰個難題，同埋 ml-kem、ml-dsa 兩個 crate 點樣用佢。"),
    ("y.open", "Open the full explainer", "전체 설명 보기", "睇完整解說"),
    ("y.teaser", "One worked example from the explainer: move the noise slider and watch the attacker's algebra stop working.", "설명 가운데 직접 해 보는 예제 하나입니다. 잡음 슬라이더를 움직이면 공격자의 계산이 더 이상 통하지 않는 것을 볼 수 있습니다.", "解說入面其中一個可以親手試嘅例子：拉下雜訊滑桿，睇住攻擊者嘅代數計唔通。"),
    ("grp.start", "Start", "시작", "開始"),
    ("grp.wallet", "Wallet", "지갑", "錢包"),
    ("grp.security", "Security", "보안", "安全"),
    ("grp.learn", "Learn", "배우기", "學習"),
    ("grp.tools", "Tools", "도구", "工具"),
    ("nav.connect", "Connect Claude Code", "Claude Code 연결", "連接 Claude Code"),
    ("nav.arch", "Architecture & structure", "아키텍처와 구조", "架構同結構"),
    ("rail.foot", "Study project. Not audited. Not for real funds.", "학습용 프로젝트. 감사받지 않음. 실제 자금에 쓰지 마세요.", "學習用項目。未經審計。唔好用喺真資金。"),
    ("ov.eyebrow", "Post-quantum MCP server in Rust", "Rust로 만든 양자내성 MCP 서버", "用 Rust 寫嘅後量子 MCP 伺服器"),
    ("ov.cta1", "Connect Claude Code", "Claude Code 연결하기", "連接 Claude Code"),
    ("ov.cta2", "Break the assumptions", "가정 깨 보기", "拆解假設"),
    ("ov.cta3", "See how it works", "동작 원리 보기", "睇下點運作"),
    ("ov.st1", "transports: stdio, HTTP, PQ channel", "전송 방식: stdio, HTTP, PQ 채널", "傳輸方式：stdio、HTTP、PQ 通道"),
    ("ov.st2", "MCP tools", "MCP 도구", "MCP 工具"),
    ("ov.st3", "attack demos", "공격 데모", "攻擊示範"),
    ("ov.st4", "security assumptions checked", "점검한 보안 가정", "檢查咗嘅安全假設"),
    ("k.title", "Use it in Claude Code", "Claude Code에서 써 보기", "喺 Claude Code 入面用"),
    ("k.lead", "Four short steps: paste one command, start Claude Code, ask in plain words, and disconnect when you are done. The server is already running behind this page.", "짧은 네 단계입니다. 명령 한 줄을 붙여 넣고, Claude Code를 시작하고, 평소 쓰는 말로 요청하고, 다 쓰면 연결을 해제합니다. 서버는 이 페이지 뒤에서 이미 실행 중입니다.", "四個簡單步驟：貼一行指令、開 Claude Code、用平常說話叫佢做、用完就斷開。伺服器已經喺呢頁背後運行緊。"),
    ("k.s1", "Connect", "연결", "連接"),
    ("k.s1.d", "Paste this in a terminal. It tells Claude Code where this running MCP server is. The address is the one you opened this page with, so it also works from another machine.", "터미널에 붙여 넣으세요. 실행 중인 이 MCP 서버의 위치를 Claude Code에 알려 줍니다. 주소는 이 페이지를 연 주소와 같아서 다른 컴퓨터에서도 동작합니다.", "喺終端機貼上。佢話畀 Claude Code 知呢個運行緊嘅 MCP 伺服器喺邊。地址同你開呢頁用嘅一樣，所以喺第二部機都用得。"),
    ("k.or", "or", "또는", "或者"),
    ("k.alt.title", "Install it as a local program instead of step 1", "1단계 대신 로컬 프로그램으로 설치", "代替第 1 步：裝做本機程式"),
    ("k.alt.d", "Only on the machine that has this project. Run it in the project folder: Claude Code then starts the server itself, so nothing needs to be running. In step 2 it is listed as pqmcp, not pqmcp-web.", "이 프로젝트가 있는 컴퓨터에서만 됩니다. 프로젝트 폴더에서 실행하세요. Claude Code가 서버를 직접 띄우므로 따로 실행해 둘 필요가 없습니다. 2단계에서는 pqmcp-web이 아니라 pqmcp로 표시됩니다.", "只限有呢個項目嘅機。喺項目資料夾執行：之後 Claude Code 會自己開伺服器，唔使預先運行。第 2 步會顯示做 pqmcp，唔係 pqmcp-web。"),
    ("k.remote", "You opened this page from another machine. The command above only works if port {0} of this server is reachable from the machine where Claude Code runs.", "이 페이지를 다른 컴퓨터에서 열었습니다. 위 명령은 Claude Code가 실행되는 컴퓨터에서 이 서버의 {0}번 포트에 접속할 수 있어야 동작합니다.", "你係喺第二部機開呢頁。上面嘅指令要喺行 Claude Code 嗰部機連到呢個伺服器嘅 {0} 埠先用得。"),
    ("k.s2", "Start Claude Code and check", "Claude Code 시작과 확인", "開 Claude Code 再檢查"),
    ("k.s2.d", "Start it, then type /mcp. You should see pqmcp-web listed as connected.", "시작한 뒤 /mcp를 입력하세요. pqmcp-web이 연결된 것으로 표시되어야 합니다.", "開咗之後打 /mcp。應該見到 pqmcp-web 顯示已連接。"),
    ("k.s3", "Try these prompts", "이 프롬프트를 써 보세요", "試下呢啲提示詞"),
    ("k.s3.d", "Copy one, paste it into Claude Code. They go in order: wallet, second wallet, sign, verify, envelope, attacks.", "하나를 복사해 Claude Code에 붙여 넣으세요. 순서는 지갑, 두 번째 지갑, 서명, 검증, 봉투, 공격입니다.", "複製一個，貼入 Claude Code。次序係：錢包、第二個錢包、簽署、驗證、信封、攻擊。"),
    ("k.p1", "Create a post-quantum wallet called alice and show me its address.", "alice라는 양자내성 지갑을 만들고 주소를 보여 줘.", "開一個叫 alice 嘅後量子錢包，話我知個地址。"),
    ("k.p2", "Create the second wallet of alice's mnemonic (wallet index 1) and call it alice-2.", "alice의 니모닉으로 두 번째 지갑(지갑 인덱스 1)을 만들고 이름은 alice-2로 해 줘.", "用 alice 嘅助記詞開第二個錢包（錢包索引 1），叫佢 alice-2。"),
    ("k.p3", "Sign the message \"I approve transfer 42\" with alice-2.", "alice-2로 \"I approve transfer 42\" 메시지에 서명해 줘.", "用 alice-2 簽 \"I approve transfer 42\" 呢個訊息。"),
    ("k.p4", "Verify that signature against the message and alice-2's public key and address.", "그 서명을 메시지, alice-2의 공개 키와 주소로 검증해 줘.", "用訊息、alice-2 嘅公鑰同地址驗證嗰個簽名。"),
    ("k.p5", "Change one word of the message and verify again. It should fail.", "메시지에서 단어 하나를 바꿔 다시 검증해 줘. 실패해야 해.", "改訊息其中一個字再驗證。應該會失敗。"),
    ("k.p6", "Seal the text \"meet at noon\" for alice-2 with context \"notes\", then open it with alice-2.", "\"meet at noon\"을 컨텍스트 \"notes\"로 alice-2 앞으로 봉인한 다음 alice-2로 열어 줘.", "用上下文 \"notes\" 將 \"meet at noon\" 密封畀 alice-2，再用 alice-2 打開。"),
    ("k.p7", "Run every demo of the channel self-test and tell me which security assumption each one tests.", "채널 자가 점검의 데모를 전부 실행하고 각각 어떤 보안 가정을 시험하는지 알려 줘.", "執行通道自我測試嘅所有示範，話我知每個示範測試緊邊個安全假設。"),
    ("k.s4", "Disconnect when done", "끝나면 연결 해제", "用完就斷開"),
    ("k.s4.d", "Removes the entry from Claude Code. Wallets stay.", "Claude Code에서 항목을 지웁니다. 지갑은 그대로 남습니다.", "由 Claude Code 移除呢項登記。錢包會保留。"),
    ("k.note", "This connection is plain HTTP: fine on this machine or over Tailscale, not on an open network. What Claude reads from a tool goes to the model provider, so do not ask it to export a mnemonic you care about.", "이 연결은 평문 HTTP입니다. 이 컴퓨터 안이나 Tailscale 위에서는 괜찮지만 공개 네트워크에서는 쓰지 마세요. Claude가 도구에서 읽은 내용은 모델 제공자에게 전달되므로 중요한 니모닉은 내보내 달라고 하지 마세요.", "呢個連接係明文 HTTP：喺呢部機或者經 Tailscale 冇問題，開放網絡就唔好用。Claude 喺工具讀到嘅嘢會傳去模型供應商，所以重要嘅助記詞唔好叫佢匯出。"),
    ("copy", "Copy", "복사", "複製"),
    ("copied", "Copied", "복사됨", "已複製"),
    ("copy.fail", "Select the text and copy it", "텍스트를 선택해 복사하세요", "請揀選文字再複製"),
    ("a.title", "Architecture, logic flow and program structure", "아키텍처, 로직 흐름, 프로그램 구조", "架構、邏輯流程同程式結構"),
    ("a.lead", "Click a part of the map, step through the post-quantum handshake and the other flows, and browse the folders and recipes of the project.", "구성도의 구성 요소를 누르고, 양자내성 핸드셰이크와 다른 흐름을 단계별로 따라가고, 프로젝트의 폴더와 레시피를 살펴보세요.", "撳架構圖上面嘅組件，逐步睇後量子握手同其他流程，再睇下項目嘅資料夾同做法。"),
    ("e.second", "Use the second wallet (index 1)", "두 번째 지갑 사용 (인덱스 1)", "用第二個錢包（索引 1）"),
    ("e.second.hint", "Fills in the second wallet of the selected wallet's mnemonic, creating it if needed. Seal goes to it, and Open uses its key.", "선택한 지갑의 니모닉으로 만든 두 번째 지갑을 채워 넣습니다. 없으면 만듭니다. 봉인은 그 지갑 앞으로, 열기는 그 지갑의 키로 합니다.", "填入揀咗嗰個錢包嘅助記詞所生成嘅第二個錢包，冇就會開一個。密封係畀佢，打開就用佢條鑰匙。"),
    ("e.second.done", "Recipient is the second wallet: {0} (index {1})", "받는 쪽은 두 번째 지갑입니다: {0} (인덱스 {1})", "收件人係第二個錢包：{0}（索引 {1}）"),
    ("w.index.hint", "One mnemonic gives many wallets. Index 0 is the first; “Next wallet” adds the next index of the same mnemonic.", "니모닉 하나로 지갑을 여러 개 만듭니다. 인덱스 0이 첫 번째이고, “다음 지갑”은 같은 니모닉의 다음 인덱스를 추가합니다.", "一組助記詞可以生成多個錢包。索引 0 係第一個；「下一個錢包」會加同一組助記詞嘅下一個索引。"),
    ("w.th.index", "Index", "인덱스", "索引"),
    ("w.derive", "Next wallet", "다음 지갑", "下一個錢包"),
    ("w.derived", "Created {0} ({1}): wallet index {2} of the same mnemonic", "{0} ({1}) 생성: 같은 니모닉의 지갑 인덱스 {2}", "開好咗 {0}（{1}）：同一組助記詞嘅錢包索引 {2}"),
    ("d.oversize", "Oversized frames", "초대형 프레임", "超大訊框"),
    ("d.abel-002", "Secrets in output", "출력에 비밀 값 노출", "輸出洩漏秘密"),
    ("d.abel-003", "Unauthenticated RPC", "인증 없는 RPC", "冇認證嘅 RPC"),
    ("c.asa.title", "ASA-2026-001 edge cases", "ASA-2026-001 경계 사례", "ASA-2026-001 邊界個案"),
    ("c.asa.lead", "Abelian's advisory listed four bugs. Each one is tried here against the running server: non-canonical encodings (ABEL-001), secrets in output (ABEL-002), unauthenticated RPC (ABEL-003), oversized messages (ABEL-004).", "Abelian 보안 권고에는 버그 네 개가 있었습니다. 실행 중인 서버를 상대로 하나씩 시도합니다: 비정규 인코딩(ABEL-001), 출력에 비밀 값 노출(ABEL-002), 인증 없는 RPC(ABEL-003), 초대형 메시지(ABEL-004).", "Abelian 嘅安全公告列出四個漏洞。呢度逐個對住運行緊嘅伺服器試：非規範編碼（ABEL-001）、輸出洩漏秘密（ABEL-002）、冇認證嘅 RPC（ABEL-003）、超大訊息（ABEL-004）。"),
    ("c.asa.run", "Run all four checks", "네 가지 모두 점검", "四項全部檢查"),
    ("c.asa.summary", "{0} of {1} advisory findings do not reproduce here", "권고 항목 {1}개 중 {0}개가 여기서는 재현되지 않음", "公告 {1} 項之中有 {0} 項喺呢度重現唔到"),
    ("d.classical", "Classical only", "고전 암호만 쓰는 경우", "只用傳統密碼"),
    // docs
    ("doc.title", "Spec & docs", "명세와 문서", "規格同文件"),
    ("doc.lead", "What was written before and during the work, read live from the MCP server's resources.", "작업 전과 작업 중에 쓴 문서입니다. MCP 서버의 리소스에서 바로 읽어 옵니다.", "開工之前同期間寫低嘅文件，即時由 MCP 伺服器嘅資源讀返嚟。"),
    ("doc.c1", "Threat model and the table of 10 security assumptions", "위협 모델과 보안 가정 10개의 표", "威脅模型同 10 個安全假設嘅表"),
    ("doc.c1.d", "Whether each assumption breaks under a quantum attacker, and what the channel does about it.", "각 가정이 양자 공격에 깨지는지, 채널이 어떻게 막는지 적혀 있습니다.", "每個假設喺量子攻擊之下會唔會失守，同埋通道點樣應對。"),
    ("doc.c2", "Break-it demos", "일부러 깨 보는 데모", "親手拆解嘅示範"),
    ("doc.c2.d", "Downgrade, man in the middle, replay, tamper, reorder, encoding edge cases, oversized frames; and classical only, which is explained rather than run.", "다운그레이드, 중간자 공격, 재전송, 변조, 순서 바꾸기, 인코딩 경계 사례, 초대형 프레임이 있습니다. 고전 암호만 쓰는 경우는 실행하지 않고 설명만 합니다.", "降級、中間人攻擊、重放、竄改、調亂次序、編碼邊界個案、超大訊框；仲有只用傳統密碼，呢個只係解釋，唔會執行。"),
    ("doc.c3", "Handshake and record layer spec, test list", "핸드셰이크와 레코드 계층 명세, 테스트 목록", "握手同記錄層規格、測試清單"),
    ("doc.c3.d", "Message layouts, key derivation, rules, and the tests that cover them.", "메시지 구조, 키 유도, 규칙, 그리고 이를 확인하는 테스트입니다.", "訊息格式、鑰匙推導、規則，同埋對應嘅測試。"),
    ("doc.c4", "Commit plan and order of work", "커밋 계획과 작업 순서", "提交計劃同工作次序"),
    ("doc.c4.d", "The small-commit plan and the one-day schedule from the spec.", "명세에 적힌, 작은 커밋으로 나눈 계획과 하루 일정입니다.", "規格入面分細提交嘅計劃，同埋一日內嘅時間表。"),
    ("doc.c5", "Worklog", "작업 기록 (WORKLOG)", "工作記錄（WORKLOG）"),
    ("doc.c5.d", "What was done, what failed, what was decided, step by step.", "단계마다 무엇을 했고, 무엇이 실패했고, 무엇을 결정했는지 남긴 기록입니다.", "每一步做咗咩、邊度失敗、決定咗咩。"),
    ("doc.open", "Open", "열기", "打開"),
    ("doc.run", "Go to the demos", "데모로 이동", "去示範嗰頁"),
    ("doc.pick", "Choose a card above to read the document.", "위 카드에서 문서를 고르세요.", "喺上面揀一張卡嚟睇文件。"),
    ("doc.english", "The documents are written in English.", "문서 본문은 영어로 쓰여 있습니다.", "文件內容係用英文寫嘅。"),
    // use case
    ("u.title", "Best use case: an agent's signing key that outlives quantum computers", "대표 활용 사례: 양자컴퓨터 시대에도 유효한 에이전트 서명 키", "最佳用例：捱得過量子電腦嘅代理簽署鑰匙"),
    ("u.p1", "An AI agent calls tools on a remote MCP server. Two things about that traffic have a long life:", "AI 에이전트가 원격 MCP 서버의 도구를 호출합니다. 이 트래픽에는 오래 지켜야 할 것이 두 가지 있습니다.", "AI 代理會呼叫遠端 MCP 伺服器嘅工具。呢啲流量有兩樣嘢要長期守住："),
    ("u.li1", "Confidentiality. Tool inputs and outputs recorded today can be decrypted once X25519 falls. Use the pq transport: the session key needs ML-KEM and X25519.", "기밀성. 오늘 기록해 둔 도구 입력과 출력은 X25519가 깨지면 복호화할 수 있습니다. pq 전송 방식을 쓰세요. 세션 키를 얻으려면 ML-KEM과 X25519가 모두 필요합니다.", "保密性。今日錄低嘅工具輸入輸出，等到 X25519 被破解就解得開。用 pq 傳輸方式：會話鑰匙要 ML-KEM 同 X25519 兩樣都有先得。"),
    ("u.li2", "Authenticity. A statement the agent signs today must still be attributable in ten years. An ECDSA signature will be forgeable; an ML-DSA-87 signature is not known to be.", "인증성. 에이전트가 오늘 서명한 내용은 10년 뒤에도 누가 했는지 증명할 수 있어야 합니다. ECDSA 서명은 위조가 가능해지지만, ML-DSA-87 서명을 위조하는 방법은 알려져 있지 않습니다.", "真確性。代理今日簽嘅聲明，十年後都要證明到係邊個簽。ECDSA 簽名到時偽造得到；ML-DSA-87 簽名暫時未知有方法偽造。"),
    ("u.p2", "Run the scenario below: it uses the selected transport and wallet.", "아래 시나리오를 실행해 보세요. 선택한 전송 방식과 지갑을 사용합니다.", "執行下面個情景：會用揀咗嘅傳輸方式同錢包。"),
    ("u.statement", "Statement the agent attests to", "에이전트가 보증하는 내용", "代理作證嘅聲明"),
    ("u.run", "Run scenario", "시나리오 실행", "執行情景"),
    ("u.s1", "1. Channel: {0}. {1}", "1. 채널: {0}. {1}", "1. 通道：{0}。{1}"),
    ("u.s1.warn", " A recording of this session is readable once X25519 is broken: switch the transport to pq.", " 이 세션을 기록해 둔 것은 X25519가 깨지면 읽을 수 있습니다. 전송 방식을 pq로 바꾸세요.", " 呢個會話錄低咗嘅內容，等 X25519 一被破解就睇得到：請將傳輸方式轉做 pq。"),
    ("u.s2", "2. The agent signs the statement with ML-DSA-87: {0} bytes (ECDSA would be 64).", "2. 에이전트가 ML-DSA-87로 서명합니다: {0}바이트 (ECDSA라면 64바이트).", "2. 代理用 ML-DSA-87 簽署聲明：{0} 位元組（ECDSA 就係 64）。"),
    ("u.s3", "3. An auditor verifies it against the agent's address {0}: valid = {1}", "3. 감사자가 에이전트 주소 {0} 기준으로 검증합니다: valid = {1}", "3. 審核員用代理地址 {0} 驗證：valid = {1}"),
    ("u.s4", "4. Someone edits the statement afterwards: valid = {0} (must be false)", "4. 누군가 나중에 내용을 고칩니다: valid = {0} (false여야 함)", "4. 之後有人改咗聲明：valid = {0}（一定要係 false）"),
    ("u.s5", "5. The record is stored encrypted to the agent with the hybrid envelope ({0} bytes) and opens again.", "5. 기록을 하이브리드 봉투로 에이전트 앞으로 암호화해 보관하고({0}바이트) 다시 엽니다.", "5. 記錄用混合信封加密畀代理儲存（{0} 位元組），之後再打得開。"),
    ("u.s6", "Not shown: the wallet key lives unencrypted on the server's disk, and the signature has no domain or time binding. See SECURITY.md.", "여기서 다루지 않은 것: 지갑 키는 서버 디스크에 암호화 없이 저장되고, 서명에는 도메인이나 시각이 묶여 있지 않습니다. SECURITY.md를 보세요.", "呢度冇示範：錢包鑰匙喺伺服器磁碟度冇加密，簽名亦都冇綁定域（domain）或者時間。詳情睇 SECURITY.md。"),
    // inspector
    ("i.title", "MCP inspector", "MCP 인스펙터", "MCP 檢視器"),
    ("i.raw", "Raw JSON-RPC", "JSON-RPC 직접 보내기", "直接傳送 JSON-RPC"),
    ("i.method", "Method", "메서드", "方法"),
    ("i.params", "Params (JSON)", "매개변수 (JSON)", "參數（JSON）"),
    ("i.send", "Send", "보내기", "送出"),
    ("i.response", "Response", "응답", "回應"),
    ("i.notes", "Notifications received (logging, progress, list changes)", "받은 알림 (로그, 진행 상황, 목록 변경)", "收到嘅通知（日誌、進度、清單變更）"),
    ("i.fill", "Fill", "채우기", "填入"),
    ("i.read", "Read", "읽기", "讀取"),
    ("i.nonotes", "(none)", "(없음)", "（冇）"),
    ("i.badjson", "params are not JSON: {0}", "매개변수가 JSON이 아닙니다: {0}", "參數唔係 JSON：{0}"),
    // self-test
    ("t.title", "Self-test", "자가 점검", "自我測試"),
    ("t.hint", "The backend runs the same conformance checklist as pq-cli selftest against the MCP server over the selected transport. It creates and deletes two wallets.", "백엔드가 선택한 전송 방식으로 MCP 서버에 pq-cli selftest와 같은 적합성 점검 목록을 실행합니다. 지갑 두 개를 만들었다가 삭제합니다.", "後端會用揀咗嘅傳輸方式，對 MCP 伺服器行一次同 pq-cli selftest 一樣嘅符合性檢查清單。期間會開兩個錢包再刪除。"),
    ("t.run", "Run self-test", "자가 점검 실행", "執行自我測試"),
    ("t.summary", "{0} of {1} checks passed over {2}", "{2} 방식으로 점검 {1}개 중 {0}개 통과", "經 {2}，{1} 項檢查入面有 {0} 項通過"),
    ("t.pass", "PASS", "통과", "通過"),
    ("t.fail", "FAIL", "실패", "失敗"),
    // misc
    ("busy", "{0} over {1}…", "{1} 방식으로 {0} 실행 중…", "經 {1} 行緊 {0}…"),
    ("busy.done", "{0} over {1}: {2} ms", "{0} ({1}): {2} ms", "{0}（{1}）：{2} ms"),
    // what the console is doing while it waits (shown in the activity capsule)
    ("work.sign", "Signing with ML-DSA-87", "ML-DSA-87로 서명하는 중", "用 ML-DSA-87 簽緊名"),
    ("work.verify", "Verifying the signature", "서명 검증 중", "驗緊簽名"),
    ("work.tamper", "Tampering, then verifying again", "변조한 뒤 다시 검증하는 중", "改完再驗緊"),
    ("work.seal", "Sealing with ML-KEM-768 + X25519", "ML-KEM-768 + X25519로 봉인하는 중", "用 ML-KEM-768 + X25519 封緊"),
    ("work.open", "Opening the envelope", "봉투 여는 중", "開緊信封"),
    ("work.wallet-create", "Generating an ML-DSA-87 key pair", "ML-DSA-87 키 쌍 만드는 중", "生成緊 ML-DSA-87 密鑰對"),
    ("work.wallet-import", "Deriving the key from the mnemonic", "니모닉에서 키 유도하는 중", "由助記詞推導緊密鑰"),
    ("work.wallet-derive", "Deriving the next wallet", "다음 지갑 유도하는 중", "推導緊下一個錢包"),
    ("work.wallet-export", "Exporting the mnemonic", "니모닉 내보내는 중", "匯出緊助記詞"),
    ("work.wallet-refresh", "Loading wallets", "지갑 불러오는 중", "載入緊錢包"),
    ("work.mnemonic-random", "Drawing 24 random words", "무작위 단어 24개 뽑는 중", "抽緊 24 個隨機字"),
    ("work.crack", "Attacking the channel", "채널을 공격하는 중", "攻擊緊條通道"),
    ("work.advisory", "Running the advisory checks", "권고 점검 실행 중", "行緊建議檢查"),
    ("work.selftest", "Running the conformance checks", "적합성 점검 실행 중", "行緊符合性檢查"),
    ("work.usecase", "Running the scenario", "시나리오 실행 중", "行緊情境"),
    ("work.call", "Calling the MCP server", "MCP 서버 호출 중", "呼叫緊 MCP 伺服器"),
    ("work.doc", "Loading the document", "문서 불러오는 중", "載入緊文件"),
    ("work.done", "Done", "완료", "完成"),
    ("rpc.error", "JSON-RPC error {0}:", "JSON-RPC 오류 {0}:", "JSON-RPC 錯誤 {0}："),
    ("app.title", "pq-mcp test console", "pq-mcp 테스트 콘솔", "pq-mcp 測試控制台"),
    ("nav.aria", "Sections", "메뉴", "選單"),
    ("c.step.info", "explained, not executed", "설명만, 실행하지 않음", "只係解釋，冇執行"),
    ("s.na", "n/a", "해당 없음", "不適用"),
    ("unreachable", "the backend is not reachable", "백엔드에 연결할 수 없습니다", "連唔到後端"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_tags_map_to_the_three_languages() {
        for (tag, want) in [
            ("en", Some(0)),
            ("en-GB", Some(0)),
            ("ko", Some(1)),
            ("ko-KR", Some(1)),
            ("KO_kr", Some(1)),
            ("yue", Some(2)),
            ("yue-Hant-HK", Some(2)),
            ("zh-HK", Some(2)),
            ("zh-Hant-HK", Some(2)),
            ("zh-MO", Some(2)),
            // Mandarin locales are not Cantonese.
            ("zh-TW", None),
            ("zh-CN", None),
            ("zh", None),
            ("ja", None),
            ("", None),
        ] {
            assert_eq!(match_tag(tag), want, "{tag}");
        }
    }

    #[test]
    fn explicit_choice_beats_the_browser_and_english_is_the_fallback() {
        let tags = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(detect(&[None, None], &tags(&["ko-KR", "en"])), 1);
        // First supported browser language wins, in the browser's order.
        assert_eq!(detect(&[None, None], &tags(&["fr", "zh-HK", "ko"])), 2);
        assert_eq!(detect(&[None, None], &tags(&["zh-CN", "ja"])), 0);
        assert_eq!(detect(&[None, None], &[]), 0);
        // URL choice, then the saved preference.
        assert_eq!(
            detect(&[Some("yue".into()), Some("ko".into())], &tags(&["en"])),
            2
        );
        assert_eq!(detect(&[None, Some("ko".into())], &tags(&["en"])), 1);
        // An unknown saved value is ignored.
        assert_eq!(detect(&[Some("xx".into()), None], &tags(&["ko"])), 1);
    }

    #[test]
    fn every_key_is_unique_and_translated_with_the_same_placeholders() {
        let mut seen = std::collections::HashSet::new();
        for (key, en, ko, yue) in DICT {
            assert!(seen.insert(*key), "duplicate key {key}");
            for (lang, s) in [("en", en), ("ko", ko), ("yue", yue)] {
                assert!(!s.trim().is_empty(), "{key} has no {lang} text");
            }
            for n in 0..4 {
                let hole = format!("{{{n}}}");
                assert_eq!(en.contains(&hole), ko.contains(&hole), "{key} {hole} in ko");
                assert_eq!(
                    en.contains(&hole),
                    yue.contains(&hole),
                    "{key} {hole} in yue"
                );
            }
        }
        assert_eq!(text(1, "nav.wallets"), "지갑");
        assert_eq!(text(2, "nav.wallets"), "錢包");
        assert_eq!(text(0, "no.such.key"), "");
    }
}
