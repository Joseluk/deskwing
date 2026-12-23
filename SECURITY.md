# Security policy

deskwing is at an early stage and has no supported release yet. Fixes go to `main`.

Please report vulnerabilities privately through
[GitHub Security Advisories](https://github.com/Joseluk/deskwing/security/advisories/new), not in a
public issue. Include the commit, your operating system and desktop session, and the smallest
program that shows the problem.

deskwing reads what the operating system and other programs give it: window titles, process
names, clipboard formats and key events. All of that is untrusted input. These count as
vulnerabilities:

- Memory unsafety, or a crash, hang or unbounded use of memory, caused by such input.
- A listener that blocks, changes or injects input, or that keeps running after it was stopped.
- Data that reaches a callback which the caller did not ask for, such as keys other than the
  shortcuts given to `input::on_shortcut`.

What an application does with deskwing is the responsibility of that application. deskwing
does not hide itself from the user or from the operating system, and does not work around the
permissions that macOS asks for.
