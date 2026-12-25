//! An answer that only says what the agent will do ("Vou abrir o arquivo e trocar a linha…") and ends the turn with no
//! tool called: the person asked, and nothing happened. A small model does it often. The engine never acts on that by
//! itself: the chat says "Nada foi feito ainda." under the answer, with "Fazer agora", and only her click runs the turn
//! where the model must call a tool (`Agent::do_now`, llama.cpp's `tool_choice: "required"`). In that turn what changes
//! something is asked each time, and a standing "Sempre" does not count (`Asking::pushed`).
//!
//! Whether an answer is such a promise is a plain check of its words, with no call of any model: a mistake costs one line
//! under an answer, never an action.

/// The call with which the model says, in the turn where it must call something, that there was nothing to do.
pub const NOTHING_TO_DO: &str = "agente.nada_a_fazer";

/// How many times one click asks for the call (a file has to be read before it can be changed).
const MOST: u8 = 2;

/// What happened in the request so far.
#[derive(Debug, Default)]
pub struct Request {
    /// she clicked "Fazer agora": this is the turn that does what the answer had only said
    clicked: bool,
    /// a call that would change something was made, whatever came of it: the model's answer tells it
    tried: bool,
    asked: u8,
}

/// What to do with an answer that came with no call.
#[derive(Debug, PartialEq)]
pub enum Next {
    /// it goes to the person as it is
    Answer,
    /// it goes to the person, and under it the line that says nothing was done, with the button
    Notice,
    /// one more generation, which must call a tool (only in the turn of her click)
    Ask,
}

impl Request {
    /// The turn of her click.
    pub fn of_a_click() -> Request {
        Request { clicked: true, tried: false, asked: 1 }
    }

    pub fn clicked(&self) -> bool {
        self.clicked
    }

    pub fn called(&mut self, changes: bool) {
        self.tried |= changes;
    }

    pub fn at_answer(&mut self, promises: bool) -> Next {
        if self.tried || !promises {
            Next::Answer
        } else if self.clicked && self.asked < MOST {
            self.asked += 1;
            Next::Ask
        } else {
            Next::Notice
        }
    }
}

/// The first person about to act, or saying it did (no call was made: that is as empty), in the system's languages.
const FIRST_PERSON: &[&str] = &[
    " vou ", " irei ", " preciso ", " criei ", " alterei ", " mudei ", " movi ", " apaguei ", " renomeei ", " copiei ", " salvei ", " escrevi ", " troquei ",
    " adicionei ", " removi ", " corrigi ", " atualizei ", " coloquei ", " substitui o ", " substitui a ", " i will ", " i'll ", " i need to ", " let me ", " i have created ", " i've ",
    " i created ", " i changed ", " i moved ", " i renamed ", " i deleted ", " voy a ", " necesito ", " he creado ", " he cambiado ", " he movido ", " je vais ", " je dois ", " j'ai cree ",
    " j'ai modifie ", " ich werde ", " ich habe ", " sto per ", " ho creato ", " ho modificato ", " я сейчас ", " я создал", " 我将", " 我会", " 我已", "ます。まず", "しました。",
];

/// How a request for words starts, in the system's languages, folded: its answer may well say "I will".
const FOR_WORDS: &[&str] = &[
    "traduz", "corrij", "explique", "explica", "resum", "escreva um", "translate", "correct", "explain", "summar", "write a", "tradu", "corrig", "corrige",
    "expliqu", "escribe un", "ecris un", "ubersetz", "erklar", "korrigier", "fasse", "spiega", "riassum", "scrivi un", "перевед", "объясни", "исправ", "翻译", "解释", "翻訳", "説明",
];

fn for_words(request: &str) -> bool {
    let r = crate::defesa::fold(request);
    FOR_WORDS.iter().any(|w| r.trim_start().starts_with(w))
}

/// Whether the answer says the agent will act, or acted, for a request that wants something done.
pub fn promises(request: &str, answer: &str) -> bool {
    if for_words(request) {
        return false;
    }
    let a = format!(" {} ", crate::defesa::fold(answer).replace(['\n', '.', ',', ';', ':', '!', '(', ')', '*', '"', '“', '”'], " "));
    let full = crate::defesa::fold(answer);
    FIRST_PERSON.iter().any(|w| a.contains(w) || w.contains('。') && full.contains(w))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without her click no answer makes the engine act, however often it promises.
    #[test]
    fn only_her_click_asks_for_the_call() {
        let mut r = Request::default();
        for _ in 0..5 {
            assert_eq!(r.at_answer(true), Next::Notice);
            assert!(!r.clicked());
        }
        assert_eq!(r.at_answer(false), Next::Answer);
        // it called something that changes: the answer tells what came of it
        r.called(true);
        assert_eq!(r.at_answer(true), Next::Answer);
    }

    #[test]
    fn a_click_asks_again_after_a_read_and_then_tells() {
        let mut r = Request::of_a_click();
        assert!(r.clicked());
        r.called(false);
        assert_eq!(r.at_answer(true), Next::Ask, "it read the file and promised again");
        r.called(false);
        assert_eq!(r.at_answer(true), Next::Notice);
        let mut r = Request::of_a_click();
        r.called(true);
        assert_eq!(r.at_answer(true), Next::Answer);
    }

    #[test]
    fn the_first_person_about_to_act_is_a_promise() {
        for a in ["Vou abrir o arquivo notas.txt e trocar a linha.", "Para fazer essa alteração, preciso abrir o arquivo.", "Pronto!\n\nCriei o arquivo.", "Sure, I'll rename it.", "Voy a crear el archivo."] {
            assert!(promises("Troque a linha dois do arquivo notas.txt", a), "{a}");
        }
        for a in ["Um diff mostra o que mudou entre dois arquivos.", "Use o comando mv para renomear.", "Oi! Como posso ajudar?"] {
            assert!(!promises("O que é um diff?", a), "{a}");
        }
    }

    #[test]
    fn a_request_for_words_is_never_a_promise() {
        for (asked, answer) in [
            ("Traduza para o ingles: vou abrir o arquivo amanha", "I will open the file tomorrow."),
            ("Translate into Portuguese: I will rename the file", "Eu vou renomear o arquivo."),
            ("Corrija a frase: nos vai sair cedo", "Nós vamos sair cedo. Vou explicar a correção: o verbo concorda com o sujeito."),
            ("翻译成英文：我会打开文件", "I will open the file."),
        ] {
            assert!(!promises(asked, answer), "{asked}");
        }
        // the same words as the answer to a request to do it
        assert!(promises("Abra o arquivo notas.txt", "I will open the file tomorrow."));
    }
}
