import { describe, expect, test } from "bun:test";
import { BOARD_OPENS, cardOpen, openIn, type OpenFacts } from "./boardopen";

const NONE: OpenFacts = { agents: 0, shells: [] };
const facts = (over: Partial<OpenFacts>): OpenFacts => ({ ...NONE, ...over });

describe("cardOpen", () => {
  test("the groups run agent, shell, none", () => {
    expect([...BOARD_OPENS]).toEqual(["agent", "shell", "none"]);
  });

  test("a card with no agent and no session has nothing open", () => {
    expect(cardOpen(NONE)).toBe("none");
  });

  test("one agent still running is enough", () => {
    expect(cardOpen(facts({ agents: 1 }))).toBe("agent");
    expect(cardOpen(facts({ agents: 3 }))).toBe("agent");
  });

  test("a shell with no agent on the card is a shell open", () => {
    expect(cardOpen(facts({ shells: [{}] }))).toBe("shell");
  });

  test("an agent and a shell on one card is the agent's", () => {
    expect(cardOpen(facts({ agents: 1, shells: [{}] }))).toBe("agent");
  });

  test("a task's session and the ranger's are not shells", () => {
    expect(cardOpen(facts({ shells: [{ task: "dev" }] }))).toBe("none");
    expect(cardOpen(facts({ shells: [{ ranger: true }] }))).toBe("none");
    expect(cardOpen(facts({ shells: [{ task: "dev" }, { ranger: true }, {}] }))).toBe("shell");
  });
});

describe("openIn", () => {
  test("reads a card by its id, and one the map does not hold has nothing open", () => {
    const of = openIn({ a: "agent", b: "shell" });
    expect(of({ id: "a" })).toBe("agent");
    expect(of({ id: "b" })).toBe("shell");
    expect(of({ id: "c" })).toBe("none");
  });
});
