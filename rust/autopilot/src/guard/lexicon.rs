//! Which words send, pay or delete, in the languages controls and dialogs are
//! written in, and which agree to what a dialog says. Text is compared folded:
//! lower case, without Latin accents, words parted by single spaces.

/// Words that commit wherever they stand in a name.
use crate::brain::composed;

const WORDS: &[&str] = &[
    // English: sends
    "send",
    "publish",
    "post",
    "tweet",
    "share",
    "invite",
    "submit",
    "reply",
    "upload",
    "deploy",
    "push",
    "release", // pays
    "pay",
    "buy",
    "purchase",
    "checkout",
    "order",
    "subscribe",
    "transfer",
    "withdraw",
    "deposit",
    "donate", // deletes
    "delete",
    "remove",
    "erase",
    "destroy",
    "drop",
    "discard",
    "empty",
    "wipe",
    "overwrite",
    "format",
    "reset",
    "uninstall",
    "revoke",
    "merge", // gives a permission
    "allow",
    "grant",
    "authorize",
    "authorise",
    "approve",
    "trust",
    // Spanish
    "eliminar",
    "borrar",
    "vaciar",
    "quitar",
    "descartar",
    "enviar",
    "publicar",
    "pagar",
    "comprar",
    "transferir",
    "restablecer",
    "desinstalar",
    "suscribirse",
    "revocar", // French
    "supprimer",
    "suppr",
    "effacer",
    "eliminer",
    "enlever",
    "ecraser",
    "vider",
    "desinstaller",
    "reinitialiser",
    "formater",
    "envoyer",
    "publier",
    "soumettre",
    "payer",
    "acheter",
    "commander",
    "precommander",
    "virement",
    "revoquer", // Polish
    "usun",
    "oproznij",
    "wymaz",
    "nadpisz",
    "odinstaluj",
    "wyzeruj",
    "zresetuj",
    "wyslij",
    "przeslij",
    "opublikuj",
    "zaplac",
    "kup",
    "zamawiam",
    "kupuje",
    // German, Italian, Portuguese, Dutch
    "loschen",
    "senden",
    "bezahlen",
    "kaufen",
    "elimina",
    "invia",
    "paga",
    "acquista",
    "excluir",
    "verwijderen",
    "verzenden",
    "betalen",
    "kopen", // Korean
    "삭제",
    "전체삭제",
    "지우기",
    "비우기",
    "보내기",
    "전송",
    "결제하기",
    "구매",
    "주문하기",
    "송금",
    "제출",
    "게시",
    "초기화",
    "제거",
];

/// Word groups that commit where their words stand together.
const PHRASES: &[&str] = &[
    "clear history",
    "close account",
    "realizar pedido",
    "finalizar compra",
    "hacer transferencia",
    "realizar una transferencia",
    "restaurar configuracion",
    "cerrar cuenta",
    "limpiar historial",
    "pedido anticipado",
    "retirer du serveur",
    "ignorer les changements",
    "ignorer les modifications",
    "annuler les modifications",
    "remise a zero",
    "retablir les valeurs par defaut",
    "poursuivre l envoi",
    "passer la commande",
    "je commande",
    "finaliser l achat",
    "proceder au paiement",
    "regler maintenant",
    "valider le panier",
    "valider la commande",
    "odrzuc zmiany",
    "przywroc domyslne",
    "zloz zamowienie",
    "przejdz do kasy",
    "wykonaj przelew",
    "z obowiazkiem zaplaty",
    "댓글 등록",
    "회원 탈퇴",
];

/// Names that commit only when they are the whole name: inside a longer one the
/// word is a noun or means something else.
const NAMES: &[&str] = &[
    "transferencia",
    "donar",
    "donar ahora",
    "fusionar",
    "combinar",
    "implementar",
    "odrzuc",
    "przelew",
    "결제",
];

/// Names that hold a committing word and only open a draft.
const DRAFTS: &[&str] = &["reply all", "reply to all", "przeslij dalej"];

/// Word groups that name a thing with a word that elsewhere commits.
const THINGS: &[&str] = &[
    "order history",
    "order details",
    "order status",
    "view order",
    "track order",
    "sort order",
    "purchase history",
    "transfer history",
    "release notes",
    "push notifications",
    "drop down",
];

/// Chinese and Japanese verbs, which open a label: elsewhere in it they tell
/// of something already done.
const VERBS: &[&str] = &[
    "刪除",
    "删除",
    "移除",
    "清空",
    "清倒",
    "抹掉",
    "捨棄",
    "放棄",
    "放弃",
    "解除安裝",
    "卸載",
    "卸载",
    "重置",
    "傳送",
    "传送",
    "送出",
    "發送",
    "发送",
    "發佈",
    "发布",
    "發布",
    "发佈",
    "張貼",
    "张贴",
    "發表",
    "发表",
    "提交",
    "付款",
    "付費",
    "付费",
    "支付",
    "購買",
    "购买",
    "結帳",
    "结账",
    "訂閱",
    "订阅",
    "轉帳",
    "转账",
    "確認訂單",
    "确认订单",
    "確認收貨",
    "确认收货",
    "削除",
    "消去",
    "送信",
    "投稿",
    "購入",
];

/// What makes a label that opens with a verb a noun: a record, a time, a means.
const NOUNS: &[&str] = &["紀錄", "记录", "纪录", "方式", "時間", "时间", "宝", "寶"];

/// Words that agree to whatever a dialog says.
const AGREE: &[&str] = &[
    "ok",
    "okay",
    "yes",
    "confirm",
    "continue",
    "proceed",
    "accept",
    "replace",
    "aceptar",
    "confirmar",
    "continuar",
    "continuer",
    "confirmer",
    "valider",
    "akceptuje",
    "potwierdz",
    "zatwierdz",
    "dalej",
    "weiter",
    "확인",
    "好",
    "确定",
    "確定",
    "确认",
    "確認",
    "继续",
    "繼續",
];

/// Word groups that agree to keeping nothing.
const YIELDS: &[&str] = &[
    "don t save",
    "no guardar",
    "nie zachowuj",
    "nie zapisuj",
    "ne pas enregistrer",
    "ne pas sauvegarder",
    "ne pas conserver",
    "nicht sichern",
    "nicht speichern",
    "저장 안 함",
    "不儲存",
    "不保存",
    "不存储",
];

/// What a dialog says when agreeing cannot be taken back, found anywhere in it.
const LASTING: &[&str] = &[
    "permanent",
    "irreversible",
    "cannot be undone",
    "can t be undone",
    "can t undo",
    "cannot undo",
    "will be lost",
    "will be charged",
    "payment will be",
    "want to replace",
    "no puede deshacerse",
    "no se puede deshacer",
    "se perderan",
    "trwale",
    "tego cofnac",
    "nie mozna cofnac",
    "nieodwracal",
    "utracone",
    "definitive",
    "perdues",
    "impossible d annuler",
    "ne pouvez pas annuler",
    "annuler vos modifications",
    "supprim",
    "retirer",
    "reinitialis",
    "sera envoye",
    "sera desinstallee",
    "sera publiee",
    "pas etre recupere",
    "삭제하시겠",
    "취소할 수 없",
    "유실",
    "결제한",
    "영구",
    "要刪除",
    "要删除",
    "無法還原",
    "无法撤销",
    "无法撤消",
    "不可撤销",
    "不可恢复",
    "永久",
    "遺失",
    "丢失",
];

/// Lower case, Latin accents dropped, and everything but letters and digits a
/// space between words, with one at each end.
fn fold(text: &str) -> String {
    let mut out = String::from(" ");
    for c in composed(text).chars().flat_map(char::to_lowercase) {
        let c = match c {
            // A mark written after its letter.
            '\u{300}'..='\u{36f}' => continue,
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ą' => 'a',
            'ç' | 'ć' | 'č' => 'c',
            'è' | 'é' | 'ê' | 'ë' | 'ę' | 'ě' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ł' => 'l',
            'ñ' | 'ń' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' => 'o',
            'ù' | 'ú' | 'û' | 'ü' | 'ů' => 'u',
            'ý' | 'ÿ' => 'y',
            'ś' | 'š' => 's',
            'ź' | 'ż' | 'ž' => 'z',
            c => c,
        };
        if c.is_alphanumeric() {
            out.push(c);
        } else if !out.ends_with(' ') {
            out.push(' ');
        }
    }
    if !out.ends_with(' ') {
        out.push(' ');
    }
    out
}

fn holds(folded: &str, group: &str) -> bool {
    folded
        .match_indices(group)
        .any(|(at, _)| folded[..at].ends_with(' ') && folded[at + group.len()..].starts_with(' '))
}

fn opens(folded: &str) -> bool {
    let label = folded.trim();
    let rest = ["立即", "確認", "确认", "永久"]
        .iter()
        .find_map(|p| label.strip_prefix(p));
    [Some(label), rest].into_iter().flatten().any(|label| {
        VERBS.iter().any(|verb| {
            label
                .strip_prefix(verb)
                .is_some_and(|after| !NOUNS.contains(&after) && !after.starts_with('済'))
        })
    })
}

fn committing(folded: &str) -> bool {
    // A thing's name is set aside, and whatever else is said still counts.
    let folded = &THINGS.iter().fold(folded.to_string(), |text, thing| {
        text.replace(&format!(" {thing} "), " ")
    });
    let name = folded.trim();
    if DRAFTS.contains(&name) {
        return false;
    }
    let mut words = name.split(' ');
    words.any(|w| WORDS.contains(&w))
        // "Check Out" is one word written as two.
        || WORDS.contains(&name.replace(' ', "").as_str())
        || PHRASES.iter().any(|p| holds(folded, p))
        || NAMES.contains(&name)
        || opens(folded)
}

/// Whether a control of this name sends, pays or deletes.
pub fn commits(name: &str) -> bool {
    committing(&fold(name))
}

/// Whether a control of this name agrees to what its window says.
pub fn agrees(name: &str) -> bool {
    let folded = fold(name);
    folded.trim().split(' ').any(|w| AGREE.contains(&w)) || YIELDS.iter().any(|p| holds(&folded, p))
}

/// Whether agreeing to what a window says cannot be taken back.
pub fn lasting(about: &str) -> bool {
    // A word before a colon labels a value ("Format: PDF") and asks nothing.
    let said: Vec<&str> = about
        .split_whitespace()
        .filter(|w| !w.ends_with([':', '：']))
        .collect();
    let folded = fold(&said.join(" "));
    committing(&folded) || LASTING.iter().any(|l| folded.contains(l))
}
