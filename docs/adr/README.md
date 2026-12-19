# Architecture decision records

One file per decision that shapes OOS: what was decided, why, and what follows from it. A record is short and stays as
it was written. A decision that changes gets a new record that supersedes the old one; the old one keeps its text and
gets the status "superseded by ADR NNNN".

The other documents say how things work now. These records say why they are that way, so nobody has to find it out
again from the history.

## Categories

| Folder | What belongs there |
|---|---|
| [code/](code/) | structure of the software: crates, modules, threads, processes, data paths |
| [ui-ux/](ui-ux/) | the screen: layout, operation by touch, keys and knobs, look |
| [hardware/](hardware/) | how OOS treats the scope's hardware: FPGA, front ends, storage, what it never touches |
| [system/](system/) | boot, the card, updates, network, the image |
| [process/](process/) | how the project works: tests, guards, what may enter the tree, documentation |

A decision that touches two categories goes where its consequences are largest and names the other in its text.

## Index

<!-- index: written by tools/adr-index.py from the records; run it instead of editing these lines -->
| ADR | Category | Decision | Status |
|---|---|---|---|
| [0001](code/0001-three-crates-with-pure-hal-and-dsp.md) | code | Three crates; the hardware layer and the signal processing are pure functions | accepted, amended by ADR 0064 and ADR 0083 |
| [0002](code/0002-extension-by-registered-modules.md) | code | Decoders, measurements and analyser pages are modules behind one registration | accepted, amended by ADR 0058 |
| [0003](code/0003-gpu-drawing-in-a-helper-process.md) | code | The GPU draws from commands in a helper process; the CPU stays the fallback | accepted |
| [0004](code/0004-standard-draw-path-by-default.md) | code | Two draw paths: Standard by default, Batch to choose | superseded by ADR 0029 |
| [0005](ui-ux/0005-one-measurement-page.md) | ui-ux | One measurement page; one tap adds or removes | accepted |
| [0006](ui-ux/0006-lists-scroll-by-bar-and-finger.md) | ui-ux | Lists scroll by a scroll bar and by the finger, not by buttons | accepted |
| [0007](ui-ux/0007-top-bar-with-four-entries.md) | ui-ux | The top bar holds four entries; everything else starts from the start menu | accepted, amended by ADR 0063 |
| [0008](ui-ux/0008-own-visual-style.md) | ui-ux | An own look: neutral colours, white accent, round shapes, no empty areas | accepted |
| [0009](hardware/0009-areas-oos-never-writes.md) | hardware | OOS never writes the FPGA flash, `/rigol/data`, `uboot`, `trust` or `parameter` | accepted |
| [0010](hardware/0010-unverified-hardware-functions-are-opt-in.md) | hardware | A hardware function that is not verified on a unit is off by default | accepted |
| [0011](system/0011-oos-in-recovery-stock-stays-bootable.md) | system | OOS lives in `recovery`; the stock system stays on the card and bootable | accepted |
| [0012](system/0012-signed-updates-with-trial-start-and-rollback.md) | system | Updates are signed, started on trial and rolled back when they fail | accepted |
| [0013](process/0013-no-vendor-code-only-libc.md) | process | No vendor code or data in the tree; `libc` is the only dependency | accepted |
| [0014](process/0014-refactorings-keep-every-pixel.md) | process | A refactoring keeps every pixel and every register write | accepted, amended by ADR 0032 |
| [0015](process/0015-say-how-you-know.md) | process | Every statement about the hardware says how it is known | accepted |
| [0016](process/0016-rust-code-formatted-by-rustfmt.md) | process | Rust code is formatted by rustfmt with the tree's settings, and CI checks it | accepted |
| [0017](process/0017-lints-clippy-warnings-are-errors.md) | process | Clippy runs in CI; its warnings are errors, with a short list of allowed lints that says why | accepted, amended by ADR 0045 and ADR 0048 |
| [0018](process/0018-one-agents-md-for-people-and-agents.md) | process | One `AGENTS.md` holds the project's instructions for coding agents; it points to the rules, it does not repeat them | accepted |
| [0019](process/0019-one-style-for-text-files-and-commits.md) | process | One style for files, documents and commits, written down and checked where a tool can | accepted |
| [0020](process/0020-checks-in-layers-one-command-on-the-host.md) | process | The checks come in layers; one command runs every host layer, the same as CI | accepted, amended by ADR 0032 and ADR 0071 |
| [0021](process/0021-libc-only-on-the-scope-platform-crates-on-the-desktop.md) | process | What runs on the scope depends on `libc` only; a desktop build may use its platform's crates | superseded by ADR 0033 |
| [0022](code/0022-one-scpi-interpreter-transports-only-frame.md) | code | One SCPI interpreter in the frame loop; every remote transport only frames its messages | accepted |
| [0023](code/0023-scpi-stock-names-first-oos-identifies-as-oos.md) | code | SCPI follows the stock command names where they exist; OOS identifies itself as OOS | accepted |
| [0024](system/0024-vxi11-on-the-scope-hislip-on-a-computer-own-discovery.md) | system | VXI-11 on the scope, HiSLIP on a computer; found by mDNS / DNS-SD and LXI identification | accepted |
| [0025](system/0025-remote-services-are-bench-lan-services.md) | system | Remote services are unauthenticated bench-LAN services, each with a switch, limited by `net.allow` | accepted, amended by ADR 0054 and ADR 0089 |
| [0026](process/0026-contributions-are-signed-off-and-hold-no-vendor-material.md) | process | A contribution is signed off, holds no vendor material and enters main as reviewed commits | accepted, amended by ADR 0030 |
| [0027](system/0027-newer-wlan-drivers-as-backported-modules.md) | system | A WLAN driver of a newer kernel comes as a module beside 6.12, with a patch of its own | accepted |
| [0028](system/0028-mho900-platform-port-without-acquisition.md) | system | The MHO900 gets OOS's platform first, with no acquisition, as a board chosen at build time | superseded by ADR 0082 |
| [0029](code/0029-batch-is-the-default-draw-path.md) | code | Batch is the default draw path | superseded by ADR 0059 |
| [0030](process/0030-independent-reimplementation-from-black-box-descriptions.md) | process | OOS is an independent reimplementation: the tree holds black-box descriptions and code written to them | accepted |
| [0031](process/0031-every-change-enters-main-through-a-pull-request.md) | process | Every change enters main through a pull request, the maintainer's too; decision records are decided there | accepted |
| [0032](process/0032-ci-compares-a-pull-request-with-its-base.md) | process | CI compares the pictures and the register sequences of a pull request with its base | accepted |
| [0033](process/0033-development-on-linux-macos-and-wsl.md) | process | OOS is developed on Linux, macOS and Windows with WSL; there is no native Windows build | accepted |
| [0034](process/0034-standing-agents-get-their-task-from-a-machine-a-person-merges.md) | process | Standing agents get their task from a machine and open one pull request; a person merges | superseded by ADR 0039 |
| [0035](process/0035-every-text-has-one-home-the-wiki-comes-from-the-tree.md) | process | Every text has one home; the wiki is published from the tree, and a change brings its texts along | accepted |
| [0036](process/0036-the-rules-of-the-repository-are-files-a-change-by-others-needs-the-maintainers-review.md) | process | The rules of the repository are files in the tree; a change by anyone else needs the maintainer's review | accepted |
| [0037](process/0037-numbers-that-only-go-down.md) | process | Numbers that only go down: large files, switched-off lints, `unsafe` | accepted, amended by ADR 0086 |
| [0038](process/0038-auto-merge-for-the-maintainer-and-the-bots.md) | process | A pull request of the maintainer or of a bot we set up is merged by itself when three questions are answered | accepted, amended by ADR 0039, ADR 0041 and ADR 0042 |
| [0039](process/0039-one-development-agent-with-its-own-identity-merges-under-the-checks.md) | process | One development agent, with an identity of its own, opens and merges pull requests under the checks | accepted |
| [0040](process/0040-ci-runs-what-a-change-can-reach-and-tests-run-optimised.md) | process | CI runs the parts a change can reach, and the tests run optimised | accepted, amended by ADR 0071 and ADR 0087 |
| [0041](process/0041-equal-programs-for-the-scope-need-no-run-on-a-unit.md) | process | A change that leaves the programs for the scope byte-identical needs no run on a unit | accepted, amended by ADR 0068 |
| [0042](process/0042-a-refactoring-the-comparison-found-equal-needs-no-run-on-a-unit.md) | process | A refactoring of register-sequence code that the comparison found equal needs no run on a unit | accepted, amended by ADR 0052 |
| [0043](code/0043-one-declaration-per-setting.md) | code | A setting is one row of a table, from which the setup file, SCPI, the menu and the docs follow | accepted |
| [0044](code/0044-settings-table-real-numbers-and-row-steps.md) | code | The settings table holds the real numbers of the analyser pages, and a row may step in its own way | accepted |
| [0045](process/0045-the-toolchain-and-the-base-images-are-pinned.md) | process | The Rust tool chain and the base images of the containers are pinned | accepted |
| [0046](process/0046-every-kind-of-extension-has-a-recipe-and-a-check.md) | process | Every kind of extension has one registry, one recipe and one check that names what is missing | accepted |
| [0047](process/0047-parsers-of-outside-input-have-hostile-input-tests.md) | process | Every parser of outside input has a hostile-input test in `cargo test` | accepted |
| [0048](process/0048-too-many-arguments-is-allowed-in-hal-only.md) | process | `too_many_arguments` is allowed for the whole crate in hal only | accepted |
| [0049](code/0049-the-layers-inside-oos-ui.md) | code | The modules of `oos-ui` are in layers; a table says what a layer may name, and the crossings only go down | accepted, amended by ADR 0064 |
| [0052](process/0052-what-a-run-on-a-unit-covers-by-class-of-path.md) | process | What a run on a unit has to cover depends on the class of the path | accepted |
| [0053](code/0053-the-board-code-runs-on-a-host-against-a-simulated-unit.md) | code | The board code runs on a host against a simulated unit | accepted |
| [0054](system/0054-ssh-is-the-only-shell-on-the-network.md) | system | SSH is the only shell on the network; there is no telnet | accepted |
| [0055](code/0055-the-remote-interface-is-stable-and-versioned.md) | code | The remote interface (SCPI and HTTP) is stable and versioned | accepted |
| [0056](code/0056-add-ons-run-outside-the-core-and-use-a-stable-extension-interface.md) | code | Add-ons run outside the core and use a stable extension interface | accepted |
| [0057](system/0057-bluetooth-input-through-bluez.md) | system | Bluetooth mice and keyboards through BlueZ on a system bus of their own | accepted |
| [0058](code/0058-a-protocol-decoder-is-described-and-run-in-oos-dsp-and-shown-in-oos-ui.md) | code | A protocol decoder is described and run in oos-dsp and shown in oos-ui | accepted |
| [0059](code/0059-batch-is-the-only-draw-path.md) | code | Batch is the only draw path | accepted, amended by ADR 0098 |
| [0060](code/0060-a-menu-page-is-declared-once-in-a-table-of-pages.md) | code | A menu page is declared once, in a table of pages; a new page is one file and one line | accepted |
| [0061](code/0061-a-service-of-the-screen-has-one-shape-and-the-frame-loop-polls-one-list.md) | code | A service of the screen has one shape, and the frame loop polls the parts from one list | accepted |
| [0062](code/0062-the-state-of-the-screen-belongs-to-its-parts.md) | code | The state of the screen belongs to its parts; the fields of `Ui` itself only get fewer | accepted |
| [0063](ui-ux/0063-the-status-boxes-of-the-top-bar-come-from-one-list.md) | ui-ux | The status boxes of the top bar come from one list, right of the four entries | accepted |
| [0064](code/0064-a-layer-of-oos-ui-without-crossings-becomes-a-crate-of-its-own.md) | code | A layer of `oos-ui` without crossings becomes a crate in the workspace `ui/`, the system services first | accepted |
| [0065](process/0065-lists-every-change-adds-to-are-written-by-a-tool-or-kept-as-a-file-per-entry.md) | process | Lists that every change adds to are written by a tool or kept as a file per entry | accepted, amended by ADR 0091 |
| [0066](code/0066-the-network-services-stay-in-the-frame-loop-and-do-not-wait-for-their-clients.md) | code | The network services stay in the frame loop, and they do not wait for their clients | proposed |
| [0067](hardware/0067-a-board-family-is-a-module-behind-target-and-board-one-image-each.md) | hardware | A board family is a module behind `Target` and `Board`, with an image of its own, and drives hardware once the maintainer calls it ready | proposed |
| [0068](process/0068-the-comparison-of-the-programs-leaves-out-panic-places-and-symbol-names.md) | process | The comparison of the programs for the scope leaves out the places of their panics and their symbol names | accepted |
| [0069](process/0069-unit-tested-holds-for-the-commits-it-was-given-for.md) | process | `unit-tested` holds for the commits it was given for | accepted |
| [0070](process/0070-the-agent-switches-the-bench-units-power-through-an-outlet.md) | process | The agent switches the bench unit's power through an outlet, and runs the boot class itself | proposed, amended by ADR 0092 and ADR 0093 |
| [0071](code/0071-every-decoder-is-built-in-and-left-out-at-run-time.md) | code | Every decoder is built into oos-ui; System > Features leaves decoders out at run time | proposed |
| [0072](process/0072-the-tests-inside-the-hardware-paths-need-no-run-on-a-unit.md) | process | The tests inside the hardware paths need no run on a unit | accepted |
| [0073](process/0073-a-refactoring-the-live-run-found-equal-needs-no-run-on-a-unit.md) | process | A refactoring the live run found equal needs no run on a unit for the board code it reaches | accepted |
| [0074](code/0074-the-board-names-no-signal-code-its-policy-is-its-own-and-the-draw-pipeline-is-handed-to-it.md) | code | The board names no signal code: what its thread decides by is its own, and the draw pipeline is handed to it | proposed |
| [0075](ui-ux/0075-an-on-off-setting-is-one-switch.md) | ui-ux | A setting that is only off or on is one switch in the menus | proposed |
| [0076](ui-ux/0076-the-top-bar-holds-display-and-storage.md) | ui-ux | The top bar holds Display and Storage; Measure and Cursor are keys and start-menu entries | proposed |
| [0077](ui-ux/0077-a-menu-opens-at-what-opened-it-an-entry-pad-in-the-centre.md) | ui-ux | a menu opens at what opened it; an entry pad opens in the centre, large | proposed |
| [0078](system/0078-the-image-builds-its-own-busybox-without-network-servers.md) | system | The image builds its own busybox, without telnet and the network servers it does not run | proposed, amended by ADR 0092 |
| [0079](system/0079-the-rear-usb-port-is-a-network-link-to-one-computer.md) | system | The rear USB port is a network link to one computer, off by default | proposed |
| [0081](code/0081-the-acquisition-arms-only-what-the-deposit-workers-can-draw.md) | code | The acquisition arms only what the deposit workers can draw | superseded by ADR 0088 |
| [0083](code/0083-hot-paths-are-data-oriented-and-a-family-may-plug-in-its-own-kernels.md) | code | Hot paths are data-oriented, and a family may plug in its own kernels next to the portable reference | accepted |
| [0086](process/0086-unsafe-stands-only-in-the-files-a-list-names.md) | process | `unsafe` stands only in the files a list names | proposed |
| [0087](process/0087-a-change-of-the-gpu-helper-builds-it-and-compares-its-pictures-in-ci.md) | process | A change of the GPU helper builds it and compares its pictures in CI | proposed |
| [0088](code/0088-acquisition-and-drawing-follow-one-plan-per-screen-step-and-draw-a-record-from-one-pass-over-its-codes.md) | code | Acquisition and drawing follow one plan per screen step, and draw a record from one pass over its codes | accepted |
| [0089](system/0089-an-empty-allowed-list-admits-this-network-only.md) | system | An empty Allowed list admits this network only, not every address | accepted |
| [0090](hardware/0090-the-start-identifies-the-fpga-image-before-it-writes-to-it.md) | hardware | The start identifies the FPGA image before it writes to it, and falls back to the stock image once | accepted |
| [0091](process/0091-a-mod-rs-that-only-gains-module-lines-is-not-a-file-two-pull-requests-share.md) | process | A `mod.rs` that only gains module lines is not a file two pull requests share | accepted |
| [0092](system/0092-the-image-busybox-has-the-applets-host-tools-run-over-ssh.md) | system | The image's busybox has the applets the host tools run over SSH, flock among them | proposed |
| [0093](process/0093-the-bench-unit-is-power-cycled-through-its-own-restart.md) | process | The bench unit is power-cycled through its own Restart while it answers | proposed |
| [0094](system/0094-stage-kexec-candidates-in-the-rollback-slot.md) | system | Stage a signed kexec candidate in the rollback slot | proposed |
| [0095](system/0095-memory-pressure-stops-acquisition-before-exit.md) | system | High process memory (RSS) stops acquisition before a leak exit | proposed |
| [0098](code/0098-every-draw-adapter-shares-one-batch-contract.md) | code | Every draw adapter shares one batch and ownership contract | accepted |
| [0099](code/0099-idn-names-the-build-in-its-fourth-field-after-a-release-of-notice.md) | code | `*IDN?` names the build in its fourth field, after a release of notice | accepted |
| [0101](hardware/0101-self-calibration-results-are-one-selected-set.md) | hardware | The self-calibration's results are one set, selected by a record that is written last | proposed |
| [0102](system/0102-hislip-on-the-scope-is-a-switch-of-its-own-off-by-default.md) | system | HiSLIP on the scope is a switch of its own under Remote services, off by default | proposed |
| [0103](system/0103-releases-carry-github-build-provenance-pinned-to-the-release-workflow.md) | system | Releases carry GitHub build provenance, and only the release workflow of dekajoule/oos counts as signer | proposed |
| [0104](code/0104-auto-memory-depth-has-a-record-policy-extended-by-default-screen-at-the-same-rate.md) | code | Auto memory depth has a record policy, Extended by default, Screen at the same rate | proposed |
| [0105](process/0105-the-update-checks-signatures-and-inflates-with-vetted-crates.md) | process | The update checks signatures, hashes and inflates with vetted crates | proposed |
| [0106](system/0106-the-scope-checks-a-release-statement-the-release-job-signs-after-attesting.md) | system | The scope checks a release statement that the release job signs after attesting the image | proposed |
| [0107](code/0107-the-remote-transports-share-one-reply-budget-per-link-and-in-all.md) | code | The remote transports share one reply budget, per link and in all | proposed |
| [0108](code/0108-a-setting-states-what-its-change-starts-over.md) | code | A setting states in its row what its change starts over, and the menu and SCPI follow it | proposed |
| [0109](code/0109-a-query-whose-answer-is-not-ready-parks-its-program.md) | code | A remote query whose answer is not ready yet parks its program, bounded, with no reply room | proposed |
| [0110](hardware/0110-live-compression-is-on-by-default-where-the-policy-gains-from-it.md) | hardware | live compression is on by default where the policy says it gains | proposed |
| [0111](hardware/0111-thread-placement-and-the-xdma-interrupt-routing-are-on-by-default.md) | hardware | thread placement and the xdma interrupt routing are on by default | proposed |
| [0112](process/0112-a-co-maintainer-passes-owner-like-the-maintainer.md) | process | A co-maintainer named in a repository variable passes `owner` like the maintainer | proposed |
| [0113](hardware/0113-the-played-window-of-the-live-compression-is-on-by-default.md) | hardware | the played window of the live compression is on by default | proposed |
| [0114](hardware/0114-the-live-compression-floor-is-3-for-short-records.md) | hardware | the live compression starts at factor 3 for short records | proposed |
| [0115](code/0115-the-locked-cadence-stays-on-for-a-view-only-where-it-reads-as-many-records-as-the-free-run.md) | code | the locked cadence stays on for a view only where it reads as many records as the free run | proposed |
| [0116](hardware/0116-a-played-crop-lets-a-short-slow-record-compress.md) | hardware | a played crop lets a short slow record compress | proposed |
| [0117](system/0117-the-data-area-has-a-journal.md) | system | The data area has a journal; an existing one gets it on the owner's request | proposed |
| [0118](hardware/0118-frames-0-and-1-of-a-long-batch-are-checked-once-the-settings-stand.md) | hardware | frames 0 and 1 of a long batch are checked once the settings stand, by default | proposed |
| [0119](system/0119-a-release-candidate-is-a-prerelease-and-a-release-becomes-latest-only-on-purpose.md) | system | A release candidate is a prerelease, and a release becomes latest only on purpose | proposed |
| [0120](system/0120-a-problem-report-is-a-redacted-bundle-the-scope-never-sends.md) | system | A problem report is a redacted bundle on the scope; the scope never sends it | proposed |
| [0121](hardware/0121-aimed-batches-can-be-read-back-to-back-each-armed-right-after-the-read-before.md) | hardware | aimed batches can be read back to back, each armed right after the read before | proposed |
| [0122](hardware/0122-aimed-batches-are-read-back-to-back-by-default.md) | hardware | aimed batches are read back to back by default | proposed |
| [0123](system/0123-an-update-restarts-by-itself-after-its-kexec-install.md) | system | an update restarts by itself after its kexec install | proposed |
| [0124](code/0124-a-failed-gpu-helper-is-restarted-up-to-three-times.md) | code | A failed GPU helper is restarted up to three times, and the frame loop never waits for its end | proposed |
| [0125](process/0125-work-flows-from-discussion-to-issue-to-pull-request-to-release.md) | process | Work flows from a discussion to an issue, a pull request, main and a release, and each place has one job | accepted |
| [0126](system/0126-the-data-area-repairs-the-leftovers-of-a-cut-by-itself.md) | system | The data area repairs the leftovers of a cut by itself, and nothing else | proposed |
| [9001](hardware/9001-the-mho900-acquires-only-through-oos-s-own-start.md) | hardware | The MHO900 acquires only through OOS's own start, from OOS's own source | proposed |
| [9002](code/9002-the-screen-keeps-requests-and-shows-effective-settings.md) | code | The screen keeps requests and shows effective settings on the MHO900 and DHO800/DHO900 | accepted |
<!-- end of the index -->

## Reading order for agents

An agent (or a new contributor) reads [AGENTS.md](../../AGENTS.md) first, then this index, then the records that touch
the change: ADR 0009, 0010, 0013, 0015, 0021 and 0030 for anything near the hardware or the dependencies, ADR 0014,
0020 and 0032 for how to show that a change is safe, ADR 0016 to 0019 for how code and text look, ADR 0022 to 0025 for
SCPI, VXI-11, HiSLIP and the other network services, ADR 0026 and 0031 for how a change enters main. The records are
short on purpose; reading the ones that apply costs minutes and saves a review round.

## Writing one

1. Copy [template.md](template.md) into the category's folder as `NNNN-short-title.md`. `NNNN` is the next free number
   over all categories, so a number names one record wherever it is filed.
2. Fill it in: the context (what forced a decision, the measurements), the decision in one or two sentences, the
   alternatives that were looked at and why they lost, the consequences (also the unwelcome ones).
3. Run `tools/adr-index.py`, which writes its line into the index above from the record (ADR 0065), and commit it
   in the same pull request as the change it belongs to.
4. Open the pull request with the status `proposed`. It stays open at least 72 hours for discussion and is merged as
   `accepted` when no objection is left open, or as `rejected` (ADR 0031).

Status values: `proposed` (under discussion), `accepted`, `accepted, to be reviewed` (with the condition for the review
in the record), `accepted, amended by ADR NNNN` (it holds, with a limit or an exception that the newer record
states), `superseded by ADR NNNN`, `rejected` (kept, so the idea is not tried a second time without new facts).

A record is not rewritten when the decision changes. Two kinds of change are made in place, with the date: a
correction that leaves the decision as it was (a file that moved, a name that changed, a case the record missed while
the code already had it), and a list the record keeps up to date (such as the keys of ADR 0010). Anything else is a
new record. Both kinds go through a pull request like every other change (ADR 0031).

The rules of the tree hold here too ([CONTRIBUTING.md](../../CONTRIBUTING.md)): English, no vendor code or data, and
for every statement about the hardware how it is known.

A new rule that agents must follow gets one line in [AGENTS.md](../../AGENTS.md) that names its record (ADR 0018).

To disagree with a record, open an issue or a pull request against it. A record that is `proposed` is the cheapest
place to change course: nothing is built on it yet.
