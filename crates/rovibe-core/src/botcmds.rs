//! The Discord bot's slash commands, as Discord shows them: names, descriptions (English and French,
//! following the owner's Discord language) and options. What they do is in the `rovibe` binary
//! (`discord_actions.rs`); what they say in [`crate::bot`].

use serde_json::{Value, json};

/// Option types of Discord's application commands.
const STRING: u64 = 3;
const INTEGER: u64 = 4;
const BOOLEAN: u64 = 5;
const FILE: u64 = 11;

fn opt(kind: u64, name: &str, en: &str, fr: &str) -> Value {
    json!({
        "type": kind, "name": name, "description": en,
        "description_localizations": { "fr": fr },
        "required": false,
    })
}

fn required(mut o: Value) -> Value {
    o["required"] = json!(true);
    o
}

/// Suggested as the owner types (`discord_actions::choices`).
fn suggested(mut o: Value) -> Value {
    o["autocomplete"] = json!(true);
    o
}

fn choices(mut o: Value, list: &[(&str, &str, &str)]) -> Value {
    o["choices"] = list
        .iter()
        .map(|(value, en, fr)| json!({ "value": value, "name": en, "name_localizations": { "fr": fr } }))
        .collect();
    o
}

fn agent() -> Value {
    suggested(opt(
        STRING,
        "agent",
        "The agent: an employee of your team, or another session",
        "L'agent : un employé de ton équipe, ou une autre session",
    ))
}

fn game() -> Value {
    suggested(opt(STRING, "game", "The game", "Le jeu"))
}

fn file() -> Value {
    opt(
        FILE,
        "file",
        "A picture or a file to give with it",
        "Une image ou un fichier à donner avec",
    )
}

fn cmd(name: &str, en: &str, fr: &str, options: Vec<Value>) -> Value {
    json!({
        "name": name, "type": 1, "description": en,
        "description_localizations": { "fr": fr },
        "options": options,
        // Usable whichever way the app was added: to a server (0) or to your own account (1, "Add
        // to My Apps", the bot then shares no server with you). Contexts: servers, direct messages
        // with the bot, and other DMs and group DMs (only for an app added to your account).
        "contexts": [0, 1, 2],
        "integration_types": [0, 1],
    })
}

/// The bot's slash commands (registered for the whole application when the bot connects).
pub fn commands() -> Value {
    json!([
        cmd(
            "agents",
            "Your agents and what each one is doing; pick one to open it",
            "Tes agents et ce que fait chacun ; choisis-en un pour l'ouvrir",
            vec![game()],
        ),
        cmd(
            "talk",
            "Talk to one agent: your next messages here go straight to them",
            "Parle à un agent : tes prochains messages ici vont directement à lui",
            vec![agent()],
        ),
        cmd(
            "send",
            "Send one message to an agent; their answer comes back here",
            "Envoie un message à un agent ; sa réponse revient ici",
            vec![
                required(agent()),
                required(opt(STRING, "message", "The message", "Le message")),
                file(),
                game(),
            ],
        ),
        cmd(
            "read",
            "The last message of an agent, or the end of your conversation",
            "Le dernier message d'un agent, ou la fin de votre conversation",
            vec![required(agent()), {
                let mut o = opt(
                    INTEGER,
                    "messages",
                    "How many messages of the conversation (1 to 10)",
                    "Combien de messages de la conversation (1 à 10)",
                );
                o["min_value"] = json!(1);
                o["max_value"] = json!(10);
                o
            }],
        ),
        cmd(
            "screen",
            "The latest picture of an agent's work in Studio",
            "La dernière image du travail d'un agent dans Studio",
            vec![required(agent())],
        ),
        cmd(
            "mission",
            "Give an employee a new mission",
            "Donne une nouvelle mission à un employé",
            vec![
                required(agent()),
                required(opt(
                    STRING,
                    "task",
                    "The whole task: goal, constraints, what done means",
                    "La tâche complète : but, contraintes, quand c'est fini",
                )),
                game(),
                file(),
            ],
        ),
        cmd(
            "missions",
            "Open missions: see what one changed, accept it or send it back",
            "Les missions ouvertes : vois ce qui a changé, accepte ou renvoie",
            vec![agent()],
        ),
        cmd(
            "resolve",
            "Close the conversation of an employee who waits for you",
            "Ferme la conversation d'un employé qui t'attend",
            vec![required(agent())],
        ),
        cmd(
            "stop",
            "Stop an agent; without one, the orchestrator's current answer",
            "Arrête un agent ; sans agent, la réponse en cours de l'orchestrateur",
            vec![agent()],
        ),
        cmd(
            "model",
            "Change the model an employee works with",
            "Change le modèle avec lequel un employé travaille",
            vec![
                required(agent()),
                required(suggested(opt(
                    STRING,
                    "model",
                    "The model, or auto to let RoVibe choose",
                    "Le modèle, ou auto pour laisser RoVibe choisir",
                ))),
                choices(
                    opt(
                        STRING,
                        "effort",
                        "How hard it thinks",
                        "À quel point il réfléchit",
                    ),
                    &[
                        ("auto", "auto", "auto"),
                        ("low", "low", "faible"),
                        ("medium", "medium", "moyen"),
                        ("high", "high", "élevé"),
                        ("xhigh", "very high", "très élevé"),
                    ],
                ),
                opt(
                    BOOLEAN,
                    "now",
                    "Right away, in a new conversation (default: from their next session)",
                    "Tout de suite, dans une nouvelle conversation (sinon : à la prochaine session)",
                ),
            ],
        ),
        cmd(
            "games",
            "Your games and who works on them",
            "Tes jeux et qui travaille dessus",
            vec![],
        ),
        cmd(
            "publish",
            "Publish a game to players: it is checked first, then you confirm",
            "Publie un jeu pour les joueurs : il est vérifié, puis tu confirmes",
            vec![required(game())],
        ),
        cmd(
            "stats",
            "A game's players now and today",
            "Les joueurs d'un jeu, maintenant et aujourd'hui",
            vec![required(game())],
        ),
        cmd(
            "feedback",
            "What players wrote about a game",
            "Ce que les joueurs ont écrit sur un jeu",
            vec![required(game())],
        ),
        cmd(
            "today",
            "What the team did today and what it cost",
            "Ce que l'équipe a fait aujourd'hui et ce que ça a coûté",
            vec![],
        ),
        cmd(
            "report",
            "An employee's latest report of a day of work",
            "Le dernier rapport de journée d'un employé",
            vec![required(agent())],
        ),
        cmd(
            "ask",
            "Ask the orchestrator anything: it runs your agents for you",
            "Demande n'importe quoi à l'orchestrateur : il pilote tes agents pour toi",
            vec![required(opt(
                STRING,
                "message",
                "What you want",
                "Ce que tu veux"
            ))],
        ),
        cmd(
            "new",
            "Start a new conversation with the orchestrator",
            "Commence une nouvelle conversation avec l'orchestrateur",
            vec![],
        ),
        cmd(
            "notify",
            "What the bot does when an agent finishes, waits or fails",
            "Ce que fait le bot quand un agent finit, attend ou échoue",
            vec![required(choices(
                opt(STRING, "mode", "What you get", "Ce que tu reçois"),
                &[
                    (
                        "orchestrator",
                        "The orchestrator reports and goes on",
                        "L'orchestrateur résume et enchaîne"
                    ),
                    ("notify", "The agent's own words", "Les mots de l'agent"),
                    ("off", "Nothing", "Rien"),
                ],
            ))],
        ),
        cmd(
            "help",
            "How to use the bot",
            "Comment utiliser le bot",
            vec![]
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slash_commands_are_valid() {
        let c = commands();
        let list = c.as_array().unwrap();
        assert!(list.len() >= 18 && list.len() <= 100);
        let short = |v: &Value, what: &str| {
            let n = v.as_str().unwrap().chars().count();
            assert!((1..=100).contains(&n), "{what}: {v}");
        };
        let named = |v: &Value| {
            let n = v["name"].as_str().unwrap();
            assert!(n.len() <= 32 && n == n.to_lowercase() && !n.contains(' '));
        };
        let mut names = std::collections::BTreeSet::new();
        for cm in list {
            let name = cm["name"].as_str().unwrap();
            assert!(names.insert(name), "{name} twice");
            named(cm);
            short(&cm["description"], name);
            short(&cm["description_localizations"]["fr"], name);
            let mut optional = false;
            for o in cm["options"].as_array().unwrap() {
                named(o);
                short(&o["description"], name);
                short(&o["description_localizations"]["fr"], name);
                // Discord refuses a required option after an optional one, and choices with suggestions.
                let req = o["required"].as_bool().unwrap();
                assert!(!(req && optional), "{name}: {o}");
                optional |= !req;
                assert!(o["autocomplete"].is_null() || o["choices"].is_null());
            }
            // Shown for an app added to a server and for one added to the owner's account.
            assert_eq!(cm["integration_types"], json!([0, 1]), "{name}");
            assert_eq!(cm["contexts"], json!([0, 1, 2]), "{name}");
        }
    }
}
