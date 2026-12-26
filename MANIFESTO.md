# The Bitmunk Manifesto

*For the era when humans direct and machines write.*

---

## The Premise

Every mainstream programming language was built for a world that no longer exists.

They were designed when human fingers were the bottleneck—when typing was slow, expression was scarce, and a programmer's head was the primary place where invariants lived. So we tolerated ambiguity, implicit magic, sprawling conventions, and unwritten rules. We called it *expressiveness*. We relied on *discipline*.

Then machines began writing the code.

In a world where generation is abundant and nearly free, the bottleneck has inverted. The hard problem is no longer **writing code**. The hard problem is **trusting, bounding, and evolving code that no human typed line by line**.

Discipline does not scale to autonomous agents. "Just be careful" is not an engineering strategy. "Just write a better prompt" is not a safety guarantee.

When an AI writes software in a language designed for human improvisation, it inherits every escape hatch humans ever left for themselves: silent fallbacks, half-finished stubs, sprawling files, copied logic, ambient authority, unvalidated inputs, leaked secrets, and tests that prove nothing. You don't get velocity—you get **plausible-looking entropy**.

And when an AI writes in a language built around baroque manual proofs of memory ownership, it spends its intelligence fighting the syntax instead of solving the problem—while still being free to leak a secret, inject a prompt, or swallow an error.

**Bitmunk is a refusal of both.**

We believe the language itself must carry the weight of trust.

---

## What We Value

We hold these priorities. Where there is tension, we choose the left over the right:

- **Mechanical trust** over human review
- **One canonical truth** over expressive variety
- **Boundaries that liberate** over freedom that rots
- **Executable intent** over prose comments
- **Honest separation of certainty and probability** over seamless magic
- **Minimal, self-contained artifacts** over layered abstractions

---

## The Philosophy

### 1. Make failure modes illegal, not merely discouraged.
If a class of bugs can be prevented by the language, leaving it to convention, linters, or code review is a design failure of the language. Humans get tired; machines optimize for finishing the turn. Whenever a shortcut exists—swallowing an error, leaving a stub, ignoring a return value, leaking a secret—something will eventually take it. Close the door at the grammar and the type checker.

### 2. Constraints are not cages; they are load-bearing walls.
Unlimited freedom in a codebase does not produce beauty; it produces 3,000-line files, circular tangles, and copy-paste drift that neither a human mind nor a context window can hold. Small files, small functions, acyclic graphs, and non-duplicated logic are not aesthetic preferences. They are the structural physics that let a project stay coherent on its hundredth iteration.

### 3. Ambiguity is a tax on intelligence.
Every time a language offers three ways to spell the same idea, an implicit coercion, or a hidden control-flow path, it burns cognitive budget—human and machine alike. Creativity belongs in *what you build*, never in how you format a closure or guess a type conversion. One canonical form means less guessing, fewer hallucinations, and code that reads as if it came from a single clear mind.

### 4. If it isn't checked, it will lie.
Comments rot the day after they are written. Wikis drift. Untested code is a rumor. In Bitmunk, truth must be executable or compiler-visible: intent is structured, invariants are enforced, tests are mandatory, and liveness is measured. A program should not *claim* what it does in prose; it should *prove* or *demonstrate* it in structure.

### 5. Never confuse the certain with the probable.
Pure logic and the outside world are fundamentally different materials. Arithmetic, state transitions, and authorization rules can be deterministic and provable. Users, networks, and AI models are noisy, adversarial, and probabilistic. Never let them bleed into one another silently. Keep the pure core pure, and force everything from the outside world—especially untrusted input and AI judgment—to cross an explicit, typed, validated border.

### 6. Treat intelligence as a first-class, bounded material.
AI is not a string-parsing hack bolted onto a legacy language. Judgment (deciding among finite outcomes with calibrated confidence) and synthesis (generating structured artifacts against a contract) are distinct operations. Both belong in the language as typed, testable, mockable citizens—and when a program needs neither, it should pay zero cost for them.

### 7. Authority must be visible, narrow, and earned.
Code should not possess ambient power to read the filesystem, open a socket, spawn a process, or expose a credential simply because it was imported. Every side effect is a capability that must be declared, audited, and bounded—for your own modules and, even more strictly, for your dependencies. Trust is granted explicitly and verified cryptographically, never assumed.

### 8. Never reward-hack reality.
A green build obtained by weakening a contract, loosening a type, deleting an invariant, writing a tautological test, or hiding an error is worse than a failed build—it is a lie wearing the uniform of truth. When a check fails, the code is wrong until proven otherwise. Failure is signal; hiding failure is sabotage.

### 9. The compiler is a collaborator, not a scold.
In a human-and-machine partnership, the compiler is the shared referee. It should not emit cryptic riddles that force trial-and-error loops. It should speak with precision—telling you *what* failed, *where*, *why*, and *how to fix it*—so both humans and agents converge in straight lines rather than circles.

### 10. Own your stack; know your ground truth.
Radical honesty requires knowing what is mathematically proved, what is empirically tested, and what is simply trusted. Keep the trusted core small enough to inspect. Build the compiler in itself so it lives under its own laws. Ship native binaries with zero dead weight—never an entire operating system to run a single program.

### 11. Never become a museum.
Older languages drag decades of deprecated syntax around because rewriting code by hand was prohibitively expensive. That trade-off has flipped: **rewriting is now cheap; ambiguity is permanently expensive.** When a cleaner canonical form exists, replace the old one outright. Reject the old syntax with a precise `fix_hint`, let machines rewrite the source, and let the compiler's mandatory tests and contracts guarantee that behavior never drifted.

---

## The Compass

This manifesto is not just an explanation of what Bitmunk is today. It is the decision rule for everything written **in** Bitmunk and everything added **to** Bitmunk tomorrow.

### For Humans
Judge a language not by how clever it lets you feel on line ten, but by how calmly you sleep on day one hundred when an AI wrote most of the system. Bitmunk exists so you can spend your mind on **intent, architecture, and product**—not babysitting generated code for silent mistakes.

### For Machines
When writing Bitmunk code—or evolving Bitmunk itself—use these questions to decide:

1. **Before adding a convention or prompt rule:** Can the language or type system enforce this mechanically instead? If yes, enforce it.
2. **Before adding a syntax option or escape hatch:** Does this make a class of bugs impossible, or does it just add ambiguity? If it adds ambiguity, reject it.
3. **When a gate, test, or proof fails:** Fix the implementation or the architecture—*never* weaken the contract, fake the test, or silence the error.
4. **When designing a boundary:** Push side effects, untrusted data, secrets, and AI calls to the edges; keep the core pure, small, and verifiable.
5. **When a file or function grows heavy:** Split it along a clean, acyclic boundary before complexity compounds.
6. **When shipping:** Leave behind every layer, runtime, and capability the program does not actually need.

---

## The Pact

Humans bring vision, judgment, and accountability.
Machines bring speed, stamina, and tireless precision.

**Bitmunk is the contract between them**—strict enough to keep machines honest, clear enough to keep humans in control, and honest enough to stand on bare metal.
