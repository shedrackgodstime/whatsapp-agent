# Tutor Agent Design

## How This Agent Differs From a 1-on-1 Coding Agent

Both share the same core **ReAct / Tool-Calling** pattern (`Context → LLM → Tool Calls → Observation → Final Action`), but their environments are fundamentally different:

| Dimension | Coding Agent | JAMB Group/Channel Tutor Agent |
| :--- | :--- | :--- |
| **Audience** | Single user in an IDE | Many students in a live group or broadcast channel |
| **Triggering** | User submits an explicit prompt | Continuous group stream + scheduled tutorial timers |
| **Silence** | Always replies to a prompt | Must actively decide when to **stay silent** |
| **Output Style** | Long markdown / code diffs | Short, human-paced chat messages & interactive drills |
| **Memory Scope** | Workspace / conversation | Per-`Room` and active tutorial (participant identity, session transcript, topic state) |

---

## Core Behaviors

### 1. Gatekeeping (`stay_silent`)
In a busy student group, learners greet each other, joke, and chat off-topic. Replying to every message breaks immersion and spams the channel.
- Every inbound message from a registered `Room` passes through a gatekeeper step (rule pre-filter + explicit `stay_silent` tool/decision) before generating a full response.
- The agent engages when:
  - It is directly mentioned or replied to,
  - A student asks a relevant question for the room's subject track, or
  - An active tutorial or quiz session is waiting for student input.

### 2. Reactive + Proactive Modes
- **Reactive (Q&A):** Student asks a question → Agent inspects recent room messages + configured `Topic`s → explains clearly step-by-step.
- **Proactive (Scheduled Tutorials):** A timer fires (*"Start Physics: Motion in N minutes"*) → Agent opens the class, delivers the lesson in bite-sized chunks, posts a past question, waits for student answers, then reveals the solution and explanation.

### 3. Domain Tools & Skills (`Tool` Trait)
Just as coding agents use file/shell tools, the tutor agent uses focused domain tools behind a clean `Tool` trait:
- `lookup_topic` / `get_syllabus_notes` — reads configured `Topic`s for the room's subject.
- `start_tutorial` / `end_tutorial` — transitions the room's active tutorial state.
- `post_quiz` / `grade_answers` — runs interactive JAMB past-question drills.
- `stay_silent` — explicitly chooses not to reply to noise.
- *(Extensible later to web search or MCP tools via the same `Tool` trait.)*

### 4. Room-Scoped Context & Human Pacing
For each registered `Room`, `ContextBuilder` assembles:
1. **Persona & Rules** (helpful, encouraging JAMB tutor; never hallucinate exam facts when unsure).
2. **Room Track & Active Topic** (e.g., *Sciences / Physics: Motion*).
3. **Enabled Skills** (instructions from configured `Skill`s).
4. **Session State** (`Idle`, `TutorialInProgress`, `QuizWaitingForAnswers`).
5. **Participant Map & Session History** (each student's turns are associated with their stable internal sender identity; active tutorial context starts at the session boundary).

Outbound replies are chunked into natural chat-sized messages with brief typing/pacing delays so the bot feels like a real human tutor.

---

## Multi-Provider LLM Abstraction (`LlmProvider` Port)

`crates/agent` defines a transport-agnostic `LlmProvider` trait driven by the `Provider` and `Model` records managed in `core`:
- Initial target: **OpenAI-compatible HTTP adapter** (covers OpenAI, OpenRouter, Groq, DeepSeek, and local Ollama).
- Future adapters: Native Gemini / Anthropic implementations behind the same `LlmProvider` trait.
