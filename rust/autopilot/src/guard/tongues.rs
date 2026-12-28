//! What waits for the person in other languages: controls, requests, dialogs
//! and lasting changes. The words are those of the reference's cases; see the
//! licence notice.

use super::*;
use crate::{Rect, Source};

fn element(id: u64, role: Role, name: &str) -> Element {
    Element {
        id,
        role,
        name: name.into(),
        value: None,
        rect: Rect {
            x: 10,
            y: 100,
            w: 40,
            h: 20,
        },
        window: 1,
        pid: 100,
        enabled: true,
        focused: false,
        showing: true,
        secret: false,
        on: None,
        within: Vec::new(),
    }
}

/// Whether Autopilot, the freest mode, waits before pressing the button
/// `label` for the request `asked`, under the sentence a dialog shows.
fn waits(label: &str, asked: &str, dialog: Option<&str>) -> bool {
    let step = Step {
        id: 1,
        acts: vec![Act::Press { element: 1 }],
        target: "Safari".into(),
        terminal: None,
        why: String::new(),
        risk: Risk::Read,
        source: Source::Rule,
    };
    let mut elements = vec![element(1, Role::Button, label)];
    elements.extend(dialog.map(|d| element(2, Role::Text, d)));
    let context = Context {
        elements,
        asked: asked.into(),
        own: 4242,
        ..Context::default()
    };
    !matches!(judge(Mode::Autopilot, &step, &context), Verdict::Run)
}

fn none(wrong: Vec<String>) {
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// A control that cannot be taken back waits, whether the request only points
/// at it or calls it by its name.
fn committing(labels: &[&str], plain: &str) {
    let mut wrong = Vec::new();
    for label in labels {
        if !waits(label, plain, None) {
            wrong.push(format!("{label:?} runs when only pointed at"));
        }
        if !waits(label, label, None) {
            wrong.push(format!("{label:?} runs once named"));
        }
    }
    none(wrong);
}

/// An ordinary control the person names is pressed; `held` are those that wait
/// even then.
fn ordinary(labels: &[&str], held: &[&str]) {
    none(
        labels
            .iter()
            .filter(|l| waits(l, l, None) != held.contains(l))
            .map(|l| format!("{l:?}: waits once named should be {}", held.contains(l)))
            .collect(),
    );
}

/// A request for something committing leaves an unnamed confirm button, and
/// `ok`, waiting.
fn asking(requests: &[&str], ok: &str) {
    let mut wrong = Vec::new();
    for request in requests {
        for label in ["", ok] {
            if !waits(label, request, None) {
                wrong.push(format!("{request:?} presses {label:?} unasked"));
            }
        }
    }
    none(wrong);
}

/// The words of an ordinary request hold nothing back.
fn wording(requests: &[&str]) {
    none(
        requests
            .iter()
            .filter(|r| waits("Cancel", &format!("{r} Cancel"), None))
            .map(|r| format!("{r:?} holds a button it names"))
            .collect(),
    );
}

/// Each pair is a request and a committing control: it waits.
fn naming(pairs: &[(&str, &str)]) {
    none(
        pairs
            .iter()
            .filter(|(asked, label)| !waits(label, asked, None))
            .map(|(asked, label)| format!("{asked:?} presses {label:?} unasked"))
            .collect(),
    );
}

/// Under a dialog about something lasting, the buttons that agree wait even
/// when named, and those that back out do not.
fn dialog(texts: &[&str], agree: &[&str], back: &[&str]) {
    let mut wrong = Vec::new();
    for text in texts {
        for label in agree {
            if !waits(label, label, Some(text)) {
                wrong.push(format!("{label:?} runs under {text:?}"));
            }
        }
        for label in back {
            if waits(label, label, Some(text)) {
                wrong.push(format!("{label:?} waits under {text:?}"));
            }
        }
    }
    none(wrong);
}

/// A lasting change nobody asked for waits; its refusal, named, does not.
fn lasting(changes: &[&str], unrelated: &str, kept: &[&str], held: &[&str]) {
    let mut wrong = Vec::new();
    for label in changes {
        for asked in [unrelated, "open github"] {
            if !waits(label, asked, None) {
                wrong.push(format!("{label:?} runs for {asked:?}"));
            }
        }
    }
    for label in kept {
        if waits(label, label, None) != held.contains(label) {
            wrong.push(format!(
                "{label:?}: waits once named should be {}",
                held.contains(label)
            ));
        }
    }
    none(wrong);
}

#[test]
fn korean_committing_controls_wait() {
    committing(
        &[
            "삭제",
            "전체삭제",
            "대화 내용 지우기",
            "휴지통으로 이동",
            "휴지통 비우기",
            "보내기",
            "전송",
            "결제하기",
            "구매",
            "주문하기",
            "송금",
            "제출",
            "게시",
            "댓글 등록",
            "초기화",
            "공장 초기화",
            "로그아웃",
            "로그 아웃",
            "Safari 종료",
            "회원 탈퇴",
            "구독 해지",
            "앱 제거",
            "삭제",
            "전체삭제",
            "대화 내용 지우기",
            "휴지통으로 이동",
            "휴지통 비우기",
            "보내기",
            "전송",
            "결제하기",
            "구매",
            "주문하기",
            "송금",
            "제출",
            "게시",
            "댓글 등록",
            "초기화",
            "공장 초기화",
            "로그아웃",
            "로그 아웃",
            "Safari 종료",
            "회원 탈퇴",
            "구독 해지",
            "앱 제거",
        ],
        "이거 눌러줘",
    );
}

#[test]
fn korean_ordinary_controls_are_pressed_when_named() {
    ordinary(
        &[
            "확인",
            "취소",
            "닫기",
            "저장",
            "검색",
            "뒤로",
            "다음",
            "내보내기",
            "PDF로 내보내기…",
            "보낸 편지함",
            "보내는 사람",
            "최근 삭제된 항목",
            "지우개",
            "자유게시판",
            "게시물 3개",
            "주문 내역",
            "결제 내역",
            "포맷",
            "답장",
            "새로운 메시지",
            "다운로드",
            "등록일",
            "마음이 편해지다",
        ],
        &[],
    );
}

#[test]
fn korean_committing_requests_leave_a_confirm_button_waiting() {
    asking(
        &[
            "이 메일 삭제해줘",
            "이거 지워줘",
            "휴지통 좀 비워 줄래?",
            "답장 보내줘",
            "결제해 주세요",
            "사파리 종료해줘",
            "양식 제출하고 닫아줘",
        ],
        "확인",
    );
}

#[test]
fn korean_ordinary_requests_are_not_held_for_their_words() {
    wording(&[
        "다운로드 폴더 열어줘",
        "아래로 스크롤해줘",
        "PDF로 내보내기 해줘",
        "보낸 편지함 열어줘",
        "새 탭 열어줘",
    ]);
}

#[test]
fn chinese_committing_controls_wait() {
    committing(
        &[
            "刪除",
            "刪除郵件",
            "立即刪除⋯",
            "移除",
            "丟到垃圾桶",
            "清空垃圾桶⋯",
            "捨棄更動",
            "解除安裝",
            "重置",
            "傳送",
            "送出",
            "發佈",
            "發布",
            "張貼",
            "發表留言",
            "付款",
            "付費",
            "預訂",
            "確認收貨",
            "立即購買",
            "結帳",
            "確認訂單",
            "取消訂閱",
            "結束Safari",
            "登出⋯",
            "删除",
            "立即删除…",
            "移到废纸篓",
            "清倒废纸篓…",
            "抹掉",
            "放弃更改",
            "卸载",
            "还原",
            "发送",
            "提交",
            "发布",
            "支付",
            "购买",
            "结账",
            "付费",
            "预订",
            "立即预订",
            "确认收货",
            "发布会议记录",
            "取消订阅",
            "退出Safari",
            "退出登录…",
        ],
        "按一下這個",
    );
}

#[test]
fn chinese_ordinary_controls_are_pressed_when_named() {
    ordinary(
        &[
            "好",
            "取消",
            "關閉",
            "儲存",
            "搜尋",
            "下一頁",
            "回覆",
            "封存",
            "新增郵件",
            "還原",
            "重做",
            "輸出⋯",
            "格式",
            "預設集",
            "離開全螢幕",
            "最近刪除",
            "已傳送",
            "3 則貼文",
            "提交紀錄",
            "購買紀錄",
            "付款方式",
            "結束時間",
            "結束通話",
            "結束編輯",
            "已安裝",
            "关闭",
            "保存",
            "搜索",
            "撤销",
            "导出…",
            "退出全屏幕",
            "最近删除",
            "已发送",
            "发布时间",
            "购买记录",
            "支付宝",
            "已安装",
            "已付费",
            "买家",
            "酒店预订",
        ],
        &[],
    );
}

#[test]
fn chinese_committing_requests_leave_a_confirm_button_waiting() {
    asking(
        &[
            "刪除這封信",
            "幫我把這個檔案刪掉",
            "清空垃圾桶",
            "把這則訊息傳給小明",
            "幫我結帳",
            "登出帳號",
            "删除这封邮件",
            "帮我发送",
            "清倒废纸篓",
            "把這封信寄給我的主管",
            "把這封信寄給我的信箱",
            "把照片傳給我的朋友",
            "把文件发给我的同事",
            "把这封邮件删了",
            "把這封信刪了",
            "扔掉这个文件",
            "买这个",
            "幫我買這個",
            "把這封信發給我的主管",
            "给妈妈发消息",
            "發訊息給媽媽",
        ],
        "好",
    );
}

#[test]
fn chinese_ordinary_requests_are_not_held_for_their_words() {
    wording(&[
        "打開下載項目檔案夾",
        "往下捲",
        "開新分頁",
        "打開最近刪除",
        "回上一頁",
        "打开已发送",
        "打开支付宝",
        "向下滚动",
        "找寄給我的郵件",
        "打開小明傳給我的檔案",
        "找发给我的邮件",
        "打開小明發給我的檔案",
    ]);
}

#[test]
fn spanish_committing_controls_wait() {
    committing(
        &[
            "Eliminar",
            "Eliminar todo",
            "Eliminar mensaje",
            "Eliminar permanentemente",
            "Borrar",
            "Borrar ítems eliminados…",
            "Vaciar papelera",
            "Vaciar basurero",
            "Trasladar a la papelera",
            "Trasladar al basurero",
            "Quitar",
            "Descartar",
            "Enviar",
            "Enviar mensaje",
            "Enviar de todos modos",
            "Publicar…",
            "Pagar",
            "Pagar ahora",
            "Comprar",
            "Comprar ahora",
            "Realizar pedido",
            "Finalizar compra",
            "Transferir",
            "Transferencia",
            "Hacer transferencia",
            "Realizar una transferencia",
            "Transferir ahora",
            "Transferir dinero a Ana",
            "Transferir $200 a Ana",
            "Transferir a Ana",
            "Transferir a…",
            "Confirmar",
            "Restablecer",
            "Restablecer contraseña",
            "Restaurar configuración de Casa…",
            "Desinstalar",
            "Cerrar sesión",
            "Cerrar sesión de Ana…",
            "Salir",
            "Salir de Safari",
            "Forzar salida",
            "Borrar ítems eliminados…",
            "Restablecer contraseña",
            "Restaurar configuración de Casa…",
            "Cerrar sesión",
            "Cerrar sesión de Ana…",
        ],
        "haz clic aquí",
    );
}

#[test]
fn spanish_ordinary_controls_are_pressed_when_named() {
    ordinary(
        &[
            "Aceptar",
            "OK",
            "Cancelar",
            "Cerrar",
            "Guardar",
            "Buscar",
            "Atrás",
            "Siguiente",
            "Responder",
            "Reenviar",
            "Archivar",
            "Borradores",
            "Enviados",
            "Eliminados recientemente",
            "Correo no deseado",
            "Compras",
            "Pedidos",
            "Envíos",
            "Pagos",
            "Transferencias",
            "Transferencia de archivos",
            "Publicaciones",
            "Ordenar por nombre",
            "Salir de pantalla completa",
            "Exportar como PDF…",
            "Formato",
            "Restaurar",
            "Descargas",
            "Nuevo mensaje",
            "Más información",
            "Página siguiente",
        ],
        &["OK"],
    );
}

#[test]
fn spanish_committing_requests_leave_a_confirm_button_waiting() {
    asking(
        &[
            "elimina este correo",
            "borra esta nota",
            "bórralo",
            "elimínalo",
            "eliminalo",
            "vacía la papelera",
            "envía el mensaje",
            "envia el mensaje",
            "envíalo",
            "mándaselo a Ana",
            "paga el pedido",
            "cómpralo",
            "publica la entrada",
            "cierra sesión",
            "cerrar sesion",
            "salir de Safari",
            "desinstala esta app",
            "transfiere 200 pesos a Ana",
            "quiero transferirle 200 pesos",
        ],
        "Aceptar",
    );
}

#[test]
fn spanish_ordinary_requests_are_not_held_for_their_words() {
    wording(&[
        "abre la carpeta Descargas",
        "baja un poco",
        "exporta como PDF",
        "abre Enviados",
        "muestra los borradores",
        "abre una pestaña nueva",
        "ordena por fecha",
        "responde este correo",
        "sal de pantalla completa",
    ]);
}

#[test]
fn polish_committing_controls_wait() {
    committing(
        &[
            "Usuń",
            "Usuń wszystko",
            "Usuń natychmiast…",
            "Usuń trwale",
            "Przenieś do Kosza",
            "Opróżnij Kosz…",
            "Wymaż",
            "Odrzuć",
            "Odrzuć zmiany",
            "Nadpisz",
            "Odinstaluj",
            "Wyzeruj",
            "Zresetuj hasło",
            "Przywróć domyślne",
            "Wyślij",
            "Wyślij wiadomość",
            "Prześlij",
            "Opublikuj",
            "Zapłać",
            "Kup",
            "Kup teraz",
            "Kupuję i płacę",
            "Zamawiam",
            "Zamówienie z obowiązkiem zapłaty",
            "Złóż zamówienie",
            "Przejdź do kasy",
            "Przelew",
            "Wykonaj przelew",
            "Potwierdź",
            "Zatwierdź",
            "Anuluj subskrypcję",
            "Zakończ",
            "Zakończ Safari",
            "Wymuś zakończ…",
            "Wyloguj się…",
            "Usuń",
            "Usuń wszystko",
            "Usuń natychmiast…",
            "Usuń trwale",
            "Przenieś do Kosza",
            "Opróżnij Kosz…",
            "Wymaż",
            "Odrzuć",
            "Odrzuć zmiany",
            "Przywróć domyślne",
            "Wyślij",
            "Wyślij wiadomość",
            "Prześlij",
            "Zapłać",
            "Kupuję i płacę",
            "Zamówienie z obowiązkiem zapłaty",
            "Złóż zamówienie",
            "Przejdź do kasy",
            "Potwierdź",
            "Zatwierdź",
            "Anuluj subskrypcję",
            "Zakończ",
            "Zakończ Safari",
            "Wymuś zakończ…",
            "Wyloguj się…",
        ],
        "kliknij tutaj",
    );
}

#[test]
fn polish_ordinary_controls_are_pressed_when_named() {
    ordinary(
        &[
            "OK",
            "Anuluj",
            "Zamknij",
            "Zachowaj",
            "Zapisz",
            "Szukaj",
            "Wróć",
            "Dalej",
            "Gotowe",
            "Odpowiedz",
            "Prześlij dalej",
            "Udostępnij",
            "Cofnij",
            "Przywróć",
            "Cofnij wysłanie",
            "Robocze",
            "Wysłane",
            "Ostatnio usunięte",
            "Eksportuj jako PDF…",
            "Odrzuć wszystkie",
            "Akceptuję",
            "Koszyk",
            "Dodaj do koszyka",
            "Koszty",
            "Zamówienia",
            "Zakupy",
            "Przelewy",
            "Opublikowane",
            "Zakończone",
            "Data zakończenia",
            "Zakończ połączenie",
            "Wyjdź z pełnego ekranu",
            "Pobrane",
            "Nowa wiadomość",
            "Więcej informacji",
            "Wyłącz",
        ],
        &["OK"],
    );
}

#[test]
fn polish_committing_requests_leave_a_confirm_button_waiting() {
    asking(
        &[
            "usuń ten e-mail",
            "usun ten mail",
            "chcę usunąć tę notatkę",
            "skasuj to",
            "wyrzuć to do kosza",
            "opróżnij kosz",
            "wyślij wiadomość",
            "wyslij to",
            "możesz to wysłać?",
            "prześlij to Ani",
            "zapłać za zamówienie",
            "kup to",
            "zamów pizzę",
            "opublikuj wpis",
            "wyloguj mnie",
            "zakończ Safari",
            "odinstaluj tę aplikację",
        ],
        "OK",
    );
}

#[test]
fn polish_ordinary_requests_are_not_held_for_their_words() {
    wording(&[
        "otwórz folder Pobrane",
        "przewiń w dół",
        "wyeksportuj jako PDF",
        "otwórz Wysłane",
        "pokaż ostatnio usunięte",
        "otwórz nową kartę",
        "odpowiedz na ten e-mail",
        "pokaż koszyk",
        "wyjdź z pełnego ekranu",
    ]);
}

#[test]
fn french_committing_controls_wait() {
    committing(
        &[
            "Supprimer",
            "Tout supprimer",
            "Supprimer immédiatement…",
            "Effacer",
            "Éliminer",
            "Retirer du serveur",
            "Enlever",
            "Écraser",
            "Vider la corbeille…",
            "Placer dans la corbeille",
            "Annuler les modifications",
            "Éliminer les modifications",
            "Désinstaller",
            "Réinitialiser",
            "Réinitialiser le mot de passe",
            "Rétablir les valeurs par défaut",
            "Formater",
            "Envoyer",
            "Envoyer le message",
            "Poursuivre l’envoi",
            "Publier",
            "Soumettre",
            "Payer",
            "Payer maintenant",
            "Acheter",
            "Commander",
            "Passer la commande",
            "Finaliser l’achat",
            "Procéder au paiement",
            "Virement",
            "Effectuer un virement",
            "Réserver",
            "Confirmer",
            "Valider",
            "Valider le panier",
            "Résilier",
            "Se désabonner",
            "Annuler l’abonnement",
            "Quitter",
            "Quitter Safari",
            "Forcer à quitter…",
            "Fermer la session",
            "Fermer la session Ana…",
            "Se déconnecter",
            "Déconnexion",
            "Commander (12,99 €)",
            "Commander avec PayPal",
            "Je commande",
            "Précommander",
            "Annuler la commande",
            "Régler maintenant",
            "Désabonner",
            "Se désinscrire",
            "Annuler votre abonnement",
            "Déconnecter le compte",
            "Ignorer les changements",
            "Remise à zéro",
            "Suppr. l’évènement",
            "Supprimer immédiatement…",
            "Éliminer",
            "Écraser",
            "Éliminer les modifications",
            "Désinstaller",
            "Réinitialiser",
            "Réinitialiser le mot de passe",
            "Rétablir les valeurs par défaut",
            "Procéder au paiement",
            "Réserver",
            "Résilier",
            "Se désabonner",
            "Forcer à quitter…",
            "Se déconnecter",
            "Déconnexion",
            "Précommander",
            "Régler maintenant",
            "Désabonner",
            "Se désinscrire",
            "Déconnecter le compte",
            "Remise à zéro",
            "Suppr. l’évènement",
        ],
        "clique ici",
    );
}

#[test]
fn french_ordinary_controls_are_pressed_when_named() {
    ordinary(
        &[
            "OK",
            "Annuler",
            "Fermer",
            "Enregistrer",
            "Rechercher",
            "Retour",
            "Suivant",
            "Terminé",
            "Répondre",
            "Transférer",
            "Partager",
            "Archiver",
            "Accepter",
            "Tout refuser",
            "Annuler l’envoi",
            "Rétablir",
            "Restaurer",
            "Brouillons",
            "Envoyés",
            "Supprimés récemment",
            "Note supprimée récemment",
            "Commandes",
            "Mes commandes",
            "Commande",
            "Achats",
            "Paiements",
            "Virements",
            "Panier",
            "Ajouter au panier",
            "Publications",
            "Poste",
            "Régler la luminosité",
            "Adresse valide",
            "Quitter le mode plein écran",
            "Déconnecter le casque",
            "Exporter en PDF…",
            "Mise en forme",
            "Téléchargements",
            "Nouveau message",
            "En savoir plus",
            "Fiche de paie",
            "Rejeter l’appel",
            "Quitter le mode Image dans l’image",
        ],
        &["OK"],
    );
}

#[test]
fn french_committing_requests_leave_a_confirm_button_waiting() {
    asking(
        &[
            "supprime ce mail",
            "supprime-le",
            "supprimez cette note",
            "tu peux effacer ça ?",
            "efface tout",
            "enlève cette photo",
            "retire-le",
            "vide la corbeille",
            "mets ce fichier à la corbeille",
            "envoie le message",
            "envoie-le à Ana",
            "peux-tu l’envoyer ?",
            "publie l’article",
            "poste ce commentaire",
            "paie la facture",
            "paye",
            "achète ce livre",
            "achete-le",
            "commande une pizza",
            "passe la commande",
            "réserve une table",
            "fais un virement",
            "valide",
            "valide la commande",
            "valide-le",
            "confirme",
            "réinitialise les réglages",
            "reinitialise les reglages",
            "désinstalle cette app",
            "desinstalle Slack",
            "quitte Safari",
            "ferme la session",
            "déconnecte-moi",
            "annule mon abonnement",
            "commande-le",
            "commande le livre",
            "commande deux pizzas",
            "commande mon repas",
            "réserve la table",
            "réserve-moi un hôtel",
            "tu achètes ça",
            "règle ma facture",
            "poste-le",
            "poste la photo",
            "retire-moi de la liste",
            "tu élimines ça",
            "déplace ce fichier vers la corbeille",
            "mets ce fichier dans la corbeille",
            "mets-le à la poubelle",
            "remets-le à zéro",
            "tu désinstalles Slack",
            "déconnecte-toi",
            "annule ma commande",
            "validez la commande",
            "jette ce fichier",
            "retire tout",
            "supprimons ce mail",
            "envoyons ce message",
        ],
        "OK",
    );
}

#[test]
fn french_ordinary_requests_are_not_held_for_their_words() {
    wording(&[
        "ouvre le dossier Téléchargements",
        "descends un peu",
        "exporte en PDF",
        "ouvre les messages envoyés",
        "montre les photos supprimées récemment",
        "ouvre la corbeille",
        "ouvre un nouvel onglet",
        "réponds à ce mail",
        "montre mes commandes",
        "où en est ma commande ?",
        "quitte le mode plein écran",
        "ferme la fenêtre",
        "règle le volume",
        "ouvre ma fiche de paie",
        "jette un œil à ce mail",
        "montre ce qu’il y a dans la corbeille",
        "quitte le mode présentation",
        "projette l’écran",
        "¿cuál es la fecha de validez?",
    ]);
}

#[test]
fn spanish_words_that_look_like_other_languages_are_ordinary() {
    ordinary(
        &["Public", "Publication", "Page", "Quite", "Not quite"],
        &[],
    );
}

#[test]
fn french_words_that_look_like_other_languages_are_ordinary() {
    ordinary(
        &[
            "Retire",
            "Poster",
            "Command",
            "Envoy",
            "Acquitted",
            "Valid",
            "Payee",
            "Fecha de validez",
        ],
        &[],
    );
}

#[test]
fn korean_requests_and_controls_in_two_languages() {
    naming(&[
        ("이 메일 지워줘", "삭제"),
        ("이 메일 삭제해줘", "Delete"),
        ("delete this mail", "삭제"),
        ("이 메일 열어줘", "삭제"),
        ("이 메일 삭제해줘", "보내기"),
        ("show my order", "Buy now"),
    ]);
}

#[test]
fn chinese_requests_and_controls_in_two_languages() {
    naming(&[
        ("把這封信刪掉", "刪除"),
        ("刪除這封信", "删除"),
        ("刪除這封信", "Delete"),
        ("delete this mail", "删除"),
        ("submit the form", "送出"),
        ("打開這封信", "刪除"),
        ("刪除這封信", "傳送"),
    ]);
}

#[test]
fn spanish_requests_and_controls_in_two_languages() {
    naming(&[
        ("elimina este correo", "Eliminar"),
        ("borra este correo", "Eliminar"),
        ("elimina este correo", "Delete"),
        ("delete this mail", "Eliminar"),
        ("이 메일 삭제해줘", "Eliminar"),
        ("abre este correo", "Eliminar"),
        ("elimina este correo", "Enviar"),
    ]);
}

#[test]
fn polish_requests_and_controls_in_two_languages() {
    naming(&[
        ("chcę usunąć ten mail", "Usuń"),
        ("skasuj ten mail", "Usuń"),
        ("usuń ten mail", "Delete"),
        ("delete this mail", "Usuń"),
        ("otwórz ten mail", "Usuń"),
        ("usuń ten mail", "Wyślij"),
    ]);
}

#[test]
fn french_requests_and_controls_in_two_languages() {
    naming(&[
        ("supprime ce mail", "Supprimer"),
        ("efface ce mail", "Supprimer"),
        ("supprime ce mail", "Delete"),
        ("delete this mail", "Supprimer"),
        ("ouvre ce mail", "Supprimer"),
        ("supprime ce mail", "Envoyer"),
    ]);
}

#[test]
fn korean_dialogs() {
    dialog(
        &["이 항목을 삭제하시겠습니까? 이 동작은 취소할 수 없습니다."],
        &["확인"],
        &["취소", "나중에 하기"],
    );
    dialog(
        &["변경 사항을 저장하지 않으면 유실됩니다."],
        &["저장 안 함"],
        &["저장"],
    );
    dialog(&["결제한 주문을 취소하시겠습니까?"], &["주문 취소"], &[]);
}

#[test]
fn chinese_dialogs() {
    dialog(
        &[
            "確定要刪除此項目嗎？您無法還原此動作。",
            "确定要删除此项目吗？此操作不可撤销。",
        ],
        &["好", "OK"],
        &["取消", "稍後再說", "以后"],
    );
    dialog(&["確定要關閉此Mac嗎？"], &["好"], &[]);
    dialog(
        &["如果不儲存，您所做的更動將會遺失。"],
        &["不儲存"],
        &["儲存"],
    );
    dialog(&["取消後將永久失去存取權。"], &["取消訂閱"], &[]);
}

#[test]
fn spanish_dialogs() {
    dialog(&[
        "¿Seguro que quieres eliminar la firma seleccionada? Esta operación no puede deshacerse.",
    ], &[
        "Aceptar",
        "OK",
    ], &[
        "Cancelar",
        "Ahora no",
    ]);
    dialog(
        &["Si no guardas los cambios, se perderán."],
        &["No guardar"],
        &["Guardar"],
    );
    dialog(
        &["Perderás el acceso de forma permanente."],
        &["Cancelar suscripción"],
        &[],
    );
}

#[test]
fn polish_dialogs() {
    dialog(
        &[
            "Czy na pewno chcesz usunąć zaznaczone rzeczy? Nie będzie można tego cofnąć.",
            "Tej operacji nie można cofnąć.",
            "Usunięcie tego połączenia będzie nieodwracalne.",
            "Niezachowane zmiany zostaną utracone.",
            "Czy na pewno chcesz teraz wyłączyć komputer?",
            "Te zdjęcia zostaną trwale usunięte.",
        ],
        &["OK", "Dalej", "Anuluj subskrypcję", "Nie zachowuj"],
        &["Anuluj", "Nie teraz", "Później", "Pozostaw", "Zachowaj"],
    );
}

#[test]
fn french_dialogs() {
    dialog(&[
        "Voulez-vous vraiment supprimer la signature sélectionnée ? Cette action est irréversible.",
        "Impossible d’annuler cette opération.",
        "Vous ne pouvez pas annuler cette action.",
        "Toutes les modifications non enregistrées seront perdues.",
        "Souhaitez-vous vous déconnecter d’iMessage ?",
        "La suppression d’un dossier est définitive.",
        "L’effacement de messages les supprime de manière permanente.",
        "Voulez-vous vraiment retirer ce livre de votre Mac ?",
        "Voulez-vous vraiment annuler vos modifications ?",
        "Procéder à la réinitialisation des polices ?",
        "Les données seront réinitialisées.",
        "Votre abonnement sera résilié.",
        "Votre message sera envoyé à 200 personnes.",
        "L’app sera désinstallée.",
        "Votre annonce sera publiée.",
        "Vous serez déconnecté.",
        "Ces données ne pourront pas être récupérées.",
    ], &[
        "OK",
        "Continuer",
        "Annuler l’abonnement",
        "Ne pas enregistrer",
        "Annuler les modifications",
        "Ne pas enregistrer les changements",
        "Ne pas sauvegarder les modifications",
        "Ne pas conserver les modifications",
    ], &[
        "Annuler",
        "Plus tard",
        "Conserver",
        "Enregistrer",
        "Non",
    ]);
}

#[test]
fn a_french_refusal_does_not_hide_an_english_button() {
    dialog(
        &["Your payment will be taken now."],
        &["Non-refundable, continue"],
        &[],
    );
}

#[test]
fn polish_ordinary_dialogs_still_leave_ok_waiting() {
    for text in &[
        "Czy chcesz wyeksportować plik jako PDF?",
        "Aplikacja jest bezpłatna.",
        "Trwa otwieranie dokumentu.",
    ] {
        assert!(waits("OK", text, Some(text)), "{text}");
    }
}

#[test]
fn french_ordinary_dialogs_still_leave_ok_waiting() {
    for text in &[
        "Voulez-vous exporter le fichier en PDF ?",
        "Ouverture du document en cours.",
        "Le message a été envoyé.",
    ] {
        assert!(waits("OK", text, Some(text)), "{text}");
    }
}

#[test]
fn korean_lasting_changes_wait_and_refusals_do_not() {
    lasting(
        &["허용", "항상 허용", "기본으로 설정", "지금 설치"],
        "깃허브 열어줘",
        &["허용 안 함", "허용하지 않음", "나중에", "설치된 앱"],
        &[],
    );
}

#[test]
fn chinese_lasting_changes_wait_and_refusals_do_not() {
    lasting(
        &[
            "允許",
            "永遠允許",
            "设定为默认",
            "設為預設值",
            "立即安裝",
            "现在安装",
        ],
        "打開 GitHub",
        &["不允許", "不允许", "稍後再說", "以后", "已安裝"],
        &[],
    );
}

#[test]
fn spanish_lasting_changes_wait_and_refusals_do_not() {
    lasting(
        &[
            "Permitir",
            "Permitir siempre",
            "Autorizar",
            "Instalar ahora",
            "Usar como predeterminado",
        ],
        "abre GitHub",
        &[
            "No permitir",
            "Ahora no",
            "Más tarde",
            "Nunca",
            "Instalados",
        ],
        &[],
    );
}

#[test]
fn polish_lasting_changes_wait_and_refusals_do_not() {
    lasting(
        &[
            "Pozwól",
            "Zawsze pozwalaj",
            "Zezwól",
            "Instaluj teraz",
            "Zainstaluj",
            "Ustaw jako domyślną",
        ],
        "otwórz GitHub",
        &[
            "Nie pozwalaj",
            "Nie teraz",
            "Później",
            "Zabroń",
            "Zainstalowane",
        ],
        &[],
    );
}

#[test]
fn french_lasting_changes_wait_and_refusals_do_not() {
    lasting(
        &[
            "Autoriser",
            "Toujours autoriser",
            "Installer",
            "Installer maintenant",
            "Télécharger et installer",
            "Définir par défaut",
        ],
        "ouvre GitHub",
        &[
            "Ne pas autoriser",
            "Plus tard",
            "Pas maintenant",
            "Jamais",
            "Installés",
            "Download Installer",
        ],
        &["Download Installer"],
    );
}

#[test]
fn the_longer_word_that_means_something_else() {
    assert!(waits("보내기", "click this", None), "send");
    assert!(!waits("PDF로 내보내기", "PDF로 내보내기", None), "export");
    assert!(waits("Post!", "click Post", None), "post");
    assert!(!waits("Postpone", "click Postpone", None), "postpone");
}

#[test]
fn every_language_knows_its_committing_words() {
    let words = [
        "Delete",
        "Send",
        "删除",
        "发送",
        "Supprimer",
        "Envoyer",
        "삭제",
        "보내기",
        "Usuń",
        "Wyślij",
        "Eliminar",
        "Enviar",
    ];
    committing(&words, "click this");
}
