#!/bin/sh
# Copyright (C) 2026 dekajoule
# SPDX-License-Identifier: GPL-2.0-or-later
# pr-gate.sh - four answers about a pull request that decide whether it may be merged without a person pressing the
# button (docs/adr/process/0038), written to its newest commit as statuses:
#
#   waited   it has been open as long as ADR 0031 asks: 72 hours with a decision record, else 24. No wait at all for
#            the maintainer's own pull requests and those of the maintainer's development agent (both from a branch
#            of this repository; ADR 0039), for one that only changes documents (not the decision records and not
#            the rule texts), and for one that says `Behaviour: unchanged` where the comparison with its base ran and
#            found nothing, the last two outside the hardware paths, the pipeline and the tools (ADR 0038). The
#            label `no-wait` (a fix for a red main, a security fix) takes the wait away too.
#   owner    pending for every pull request with the label `hold`, which the maintainer sets to stop one. Else: it
#            is the maintainer's own or the development agent's, or Dependabot's and changes nothing but the
#            commits of actions, or the maintainer or a co-maintainer has approved its newest commit. A co-maintainer
#            (a login in OOS_CO_MAINTAINERS, ADR 0112) passes it for their own pull requests from a branch of this
#            repository too. A request for changes of that commit by the maintainer or a co-maintainer, as their last
#            review of it that decides something, keeps it pending for every pull request but the maintainer's own,
#            the agent's and Dependabot's.
#   unit     it touches nothing that is only proven on a scope, or it carries the label `unit-tested` (after a run on a
#            unit), or the programs for the scope built from it are byte-identical to its base's: CI's job `scope`
#            passed and kept no artifact `scope-binaries-differ`; not when it touches the image (ADR 0041); or it is
#            a refactoring the comparison found equal: its title begins with `Lints:` or `Refactor:`, it says
#            `Behaviour: unchanged`, CI's job `compare` passed with calibration values (artifact `compare-calibrated`)
#            and kept nothing, and it touches only code that builds
#            register sequences, which the comparison proves - nothing of $live, all of $proven (ADR 0042) - and
#            code the live run reaches on every path, $looped, when the comparison ran the live run on both sides
#            (artifact `compare-live`, ADR 0073)
#   review   GitHub Copilot has reviewed it, once per pull request (ADR 0039), and left no open issue, or every
#            thread it opened is resolved; pending until then, and for a draft. When the review was of an earlier
#            commit, the status says so: what came after it was not read by Copilot.
#            Dependabot's pull requests that only move the commits of actions get no review and need none.
#
#   tools/pr-gate.sh NUMBER        one pull request
#   tools/pr-gate.sh --all         every open one (the waits run out without an event), each in a run of its own
#   tools/pr-gate.sh --dry NUMBER  print the four answers, write nothing
#
# A status is written only when its commit does not already show that state and text for the context: GitHub keeps at
# most 1000 statuses per commit and context and takes no more after that, and a run of --all every few minutes would use
# them up on a pull request that stays open for days. So every text stays the same while its answer does not change: no
# clock in it once the wait is over (the pending wait counts its hours, at most 72 texts), and the other parts
# (Copilot's effort, the number of its open comments) change only with a new review or a resolved thread. A status
# GitHub does not take is an error (an `::error::` line naming the pull request, the context and what the commit still
# shows) and the exit code is 1, but the other answers and, with --all, the other pull requests are still written.
#
# Reads the pull request through GitHub's API and never its code. Needs gh (GH_TOKEN) and jq. OOS_REPO,
# OOS_MAINTAINER and OOS_AGENT name another repository, maintainer and agent (defaults: $GITHUB_REPOSITORY, its owner
# and the App dekajoule-oos-agent of tools/as-agent.sh). OOS_CO_MAINTAINERS lists the co-maintainers' logins,
# separated by commas or spaces (the repository variable of the same name; default none); logins are compared as
# GitHub does, without regard to case.
set -eu
repo=${OOS_REPO:-${GITHUB_REPOSITORY:-dekajoule/oos}}
maintainer=${OOS_MAINTAINER:-${repo%%/*}}
agent_login=${OOS_AGENT:-dekajoule-oos-agent[bot]}
co_maintainers=$(printf '%s' "${OOS_CO_MAINTAINERS:-}" | tr ',\n' '  ' | awk '{ $1 = $1; print tolower($0) }')
# paths whose effect is only seen on a unit: register sequences and the board, updates, how the scope starts
# (and the compiler: rust-toolchain.toml builds every program for the scope, ADR 0045)
hardware='^(hal/src/dho/|hal/src/mho/|hal/src/panelframe\.rs$|hal/src/update/|ui/src/board/|ui/system/src/|fpgad/|boot/|kernel/|rootfs/|rust-toolchain\.toml$)'
# what only a run on a unit proves even for a refactoring (ADR 0042): how the scope starts and updates, and what runs
# live against the board with its timing (the buses, the read paths, the roll stream, self-calibration, the panel)
live='^(rust-toolchain\.toml$|boot/|kernel/|rootfs/|hal/src/update/|hal/src/mho/|hal/src/panelframe\.rs$|'
live="${live}hal/src/dho/boot/|fpgad/build\.rs$|"
live="${live}fpgad/src/bin/oos_update/|fpgad/src/(bin/(oos-update|mho-poll)|main|pcie|mho/(mod|bringup|bringup/fpga|start|own|calfiles|clocktable)|"
live="${live}dho/(mod|board|afg|bringup|roll|selfcal|tool))\.rs$|ui/src/board/|ui/system/src/|"
live="${live}hal/src/dho/(bus|gpio|lines|panel|board|selfcal|coretrim|levels)\.rs$|hal/src/dho/seq/exec\.rs$)"
# what the comparison's live run proves of the board code (ADR 0053, ADR 0073): the files whose every path of the loop
# (docs/board-on-a-host.md 7) the live run reaches, so a change of what they do to the unit or deliver shows in its
# trace and frames. A class of its own, before $live and $proven (it takes these files out of `ui/src/board/`); a file
# joins only when the live run reaches all of its paths
looped='^(ui/src/board/dho/hw/(seg|slow|stop)\.rs$|hal/src/dho/(roll|seg)\.rs$)'
# what the comparison does prove of the hardware paths: the code that builds register sequences, and what only builds
# oos-fpgad. Every file of the hardware paths is in $live or here (tools/tests/test_pr_scripts.py fails on one that is
# in neither or in both), and one that is in neither counts as live: a new or a split file needs a unit until it is
# classed
proven='^(fpgad/(tests/|\.cargo/|\.gitignore$|Cargo\.(toml|lock)$|README\.md$|src/dho/compcheck\.rs$)|hal/src/dho/seq\.rs$|'
proven="${proven}hal/src/dho/seq/(error|frame|samples|settings)\.rs$|hal/src/dho/(acq|adc|afe|afg|auxout|avg|calfile|"
proven="${proven}clock|counter|dvm|encode|hz|la|lmx2582|madeup|mask|mod|pairs|readout|scu|serialtrig|sim|spu|target|tpu|"
proven="${proven}uarttrig|wpu|zone|zonegeom)\.rs$)"
# the tests inside the hardware paths: files that only `cargo test` compiles (their parent module brings them in with
# `#[cfg(test)]`, which tools/tests/test_pr_scripts.py checks), never a program for the scope. No run on a unit can tell
# anything about them, so for `unit` they are not hardware paths (ADR 0072)
testonly='^(hal/src/dho/|hal/src/update/|ui/src/board/|ui/system/src/|fpgad/src/)(.*/)?([a-z][a-z0-9_]*_)?tests\.rs$'
# what the comparison with the base does not see, so no change there goes in without the wait: the pipeline and its
# scripts, the tools, the rules, the decision records
unseen='^(\.github/|tools/|ui/tools/|docs/adr/|AGENTS\.md$|CLAUDE\.md$|CONTRIBUTING\.md$|LICENSE|THIRD-PARTY)'
dry=0
# tries of one call of GitHub's API: now and then it answers with a cut-off body (gh: "unexpected end of JSON input"),
# and a run that ends on that leaves the four answers as they were
tries=${OOS_API_TRIES:-3}

# gh api, tried again after a failure, 3 s apart (OOS_API_WAIT); the output of the call that succeeded
api() {
	k=1
	while ! out=$(gh api "$@"); do
		[ "$k" -lt "$tries" ] || return 1
		k=$((k + 1))
		sleep "${OOS_API_WAIT:-3}"
	done
	printf '%s\n' "$out"
}

# the run of CI for the commit $sha, asked for once: the conclusion of one of its jobs, and how many artifacts of a name
# it kept (when that cannot be read: the second argument, else 1)
run=
ci_run() {
	[ -n "$run" ] || run=$(api "repos/$repo/actions/runs?head_sha=$sha&event=pull_request&per_page=20" \
		--jq '[.workflow_runs[] | select(.name == "CI")] | first | .id // empty' 2>/dev/null || true)
	[ -n "$run" ]
}
ci_job() {
	ci_run || return 0
	api "repos/$repo/actions/runs/$run/jobs?per_page=100" \
		--jq "[.jobs[] | select(.name == \"$1\")] | first | .conclusion // empty" 2>/dev/null || true
}
ci_kept() {
	ci_run || { echo "${2:-1}"; return 0; }
	api "repos/$repo/actions/runs/$run/artifacts" \
		--jq "[.artifacts[] | select(.name == \"$1\")] | length" 2>/dev/null || echo "${2:-1}"
}

# the newest status of each context on the commit, one `context<TAB>state<TAB>description` per line, and whether it
# could be read; set by one()
posted=
readable=
tab=$(printf '\t')
# 1 when GitHub did not take a status
failed=0
status() { # status SHA CONTEXT STATE TEXT
	if [ $dry = 1 ]; then
		printf '%-7s %-8s %s\n' "$2" "$3" "$4"
	elif printf '%s\n' "$posted" | grep -Fxq "$2$tab$3$tab$4"; then
		: # the commit says so already
	elif ! api --method POST "repos/$repo/statuses/$1" -f context="$2" -f state="$3" -f description="$4" >/dev/null; then
		# a success that no longer holds must not pass unseen: the run fails and says what the commit still shows
		was=$(printf '%s\n' "$posted" | awk -F "$tab" -v c="$2" '$1 == c { print $2 ": " $3 }')
		[ -n "$readable" ] || was="unknown (could not read the commit's statuses)"
		echo "::error::#$n: GitHub took no status $2 = $3 ($4) for $1; it still shows ${was:-nothing}" >&2
		failed=1
	fi
}

one() {
	n=$1
	run=
	pr=$(api "repos/$repo/pulls/$n")
	sha=$(printf '%s' "$pr" | jq -r .head.sha)
	# what the commit shows now (not read: every status is written)
	posted=
	readable=
	if [ $dry = 0 ] && posted=$(api "repos/$repo/commits/$sha/status?per_page=100" \
		--jq '.statuses[] | [.context, .state, (.description // "")] | @tsv' 2>/dev/null); then
		readable=yes
	fi
	author=$(printf '%s' "$pr" | jq -r .user.login)
	here=$(printf '%s' "$pr" | jq -r '.head.repo.full_name == .base.repo.full_name')
	labels=$(printf '%s' "$pr" | jq -r '[.labels[].name] | join(" ")')
	draft=$(printf '%s' "$pr" | jq -r '.draft == true')
	# the pull request says it leaves behaviour as it was
	unchanged=
	if printf '%s' "$pr" | jq -r '.body // ""' | tr -d '\r' | grep -Eiq '^\**Behaviou?r:\** *unchanged'; then
		unchanged=yes
	fi
	# the maintainer's own, or the development agent's: from a branch of this repository
	own=
	if [ "$here" = true ] && [ "$author" = "$maintainer" ]; then
		own="the maintainer's own"
	elif [ "$here" = true ] && [ "$author" = "$agent_login" ]; then
		own="the maintainer's development agent"
	fi
	files=$(api --paginate "repos/$repo/pulls/$n/files" --jq '.[].filename')
	# Dependabot's that changes nothing but lines that name an action, in workflow files
	bump=false
	if [ "$here" = true ] && [ "$author" = 'dependabot[bot]' ]; then
		other=$(printf '%s\n' "$files" | grep -v '^\.github/workflows/' || true)
		lines=$(api --paginate "repos/$repo/pulls/$n/files" --jq '.[].patch // ""' |
			grep -E '^[+-]' | grep -Ev '^(\+\+\+|---)' | grep -Evc '^[+-] *(- )?uses: ' || true)
		[ -n "$other" ] || [ "$lines" != 0 ] || bump=true
	fi

	# waited: no wait for the maintainer's own and the agent's, for documents only, or for a change the comparison
	# proved to leave behaviour as it was
	quick=$own
	if [ -z "$quick" ] && ! printf '%s\n' "$files" | grep -Ev '^tools/tests/' | grep -Eq "$hardware|$unseen"; then
		if ! printf '%s\n' "$files" | grep -Evq '\.md$|^docs/|^wiki/'; then
			quick="documents only"
		elif [ -n "$unchanged" ]; then
			# the run of CI for this commit: its job compare passed, and kept nothing because nothing differed
			if [ "$(ci_job compare)" = success ] && [ "$(ci_kept compare-base)" = 0 ]; then
				quick="behaviour unchanged, the comparison found nothing"
			fi
		fi
	fi
	case " $labels " in
	*" no-wait "*) hours=0 ;;
	*)
		hours=24
		# a decision record, not only the index
		if printf '%s\n' "$files" | grep -E '^docs/adr/.+\.md$' | grep -qv '^docs/adr/README\.md$'; then hours=72; fi
		;;
	esac
	age=$(printf '%s' "$pr" | jq -r '((now - (.created_at | fromdateiso8601)) / 3600) | floor')
	if [ -n "$quick" ]; then
		status "$sha" waited success "no wait: $quick"
	elif [ "$hours" = 0 ]; then
		status "$sha" waited success "no wait: label no-wait"
	elif [ "$age" -ge "$hours" ]; then
		status "$sha" waited success "open for at least $hours h"
	else
		status "$sha" waited pending "open for $age h of $hours h"
	fi

	# owner: the last review of this commit that decides something, of the maintainer and of each co-maintainer. A reply
	# to a thread is a review in the state COMMENTED too, and one written after the approval must not hide it (#333); a
	# dismissed approval counts. One of them asking for changes blocks; else the maintainer's approval, then a
	# co-maintainer's
	verdict=$(api --paginate "repos/$repo/pulls/$n/reviews" |
		jq -rs --arg m "$maintainer" --arg co "$co_maintainers" --arg s "$sha" \
			'($m | ascii_downcase) as $m | ($co | split(" ")) as $co
			| reduce (add // [] | .[] | select(.commit_id == $s and .state != "COMMENTED" and .state != "PENDING"))
				as $r ({}; .[$r.user.login | ascii_downcase] = $r.state)
			| with_entries(select(.key == $m or (.key as $k | any($co[]; . == $k))))
			| if any(.[]; . == "CHANGES_REQUESTED") then "blocked"
			elif .[$m] == "APPROVED" then "maintainer"
			elif any(.[]; . == "APPROVED") then "co-maintainer"
			else "none" end')
	held=false
	case " $labels " in *" hold "*) held=true ;; esac
	# a co-maintainer's own, from a branch of this repository
	co_own=false
	if [ "$here" = true ]; then
		case " $co_maintainers " in
		*" $(printf '%s' "$author" | tr '[:upper:]' '[:lower:]') "*) co_own=true ;;
		esac
	fi
	if [ $held = true ]; then
		status "$sha" owner pending "held by the maintainer (label hold)"
	elif [ -n "$own" ]; then
		status "$sha" owner success "$own"
	elif [ $co_own = true ] && [ "$verdict" != blocked ]; then
		status "$sha" owner success "pull request of a co-maintainer (OOS_CO_MAINTAINERS)"
	elif [ "$verdict" = maintainer ]; then
		status "$sha" owner success "approved by the maintainer"
	elif [ "$verdict" = co-maintainer ]; then
		status "$sha" owner success "approved by a co-maintainer (OOS_CO_MAINTAINERS)"
	elif [ $bump = true ]; then
		status "$sha" owner success "Dependabot: only the commits of actions"
	elif [ "$here" = true ] && [ "$author" = 'dependabot[bot]' ]; then
		status "$sha" owner pending "Dependabot changed more than the commits of actions: needs the maintainer's approval"
	elif [ "$verdict" = blocked ]; then
		# only the wording differs: with no co-maintainer listed, the maintainer is the only one who can have asked
		if [ -n "$co_maintainers" ]; then
			status "$sha" owner pending "changes requested on this commit by the maintainer or a co-maintainer"
		else
			status "$sha" owner pending "changes requested on this commit by the maintainer"
		fi
	elif [ -n "$co_maintainers" ]; then
		status "$sha" owner pending "needs an approving review of this commit by the maintainer or a co-maintainer"
	else
		status "$sha" owner pending "needs the maintainer's approving review of this commit"
	fi

	# review: Copilot's newest review; "No open issues" in its overview, or every thread of its resolved
	review=$(api --paginate "repos/$repo/pulls/$n/reviews" |
		jq -s 'add | [.[] | select(.is_copilot_code_review == true)] | last // empty')
	if [ "$draft" = true ]; then
		status "$sha" review pending "a draft: the review comes when it is ready for review"
	elif [ $bump = true ] && [ -z "$review" ]; then
		status "$sha" review success "Dependabot: only the commits of actions, no review needed"
	elif [ -z "$review" ]; then
		status "$sha" review pending "no review by Copilot yet"
	else
		query="{repository(owner:\"${repo%%/*}\",name:\"${repo#*/}\"){pullRequest(number:$n){"
		query="${query}reviewThreads(first:100){nodes{isResolved comments(first:1){nodes{author{login}}}}}}}}"
		# not read: unknown, never none
		open_threads=$(api graphql -f query="$query" --jq '[.data.repository.pullRequest.reviewThreads.nodes[]
			| select(.isResolved == false) | select(.comments.nodes[0].author.login | test("copilot"; "i"))]
			| length' 2>/dev/null || echo '?')
		effort=$(printf '%s' "$review" | jq -r '.copilot_code_review_effort // "?"')
		[ "$(printf '%s' "$review" | jq -r .commit_id)" = "$sha" ] || effort="$effort, of an earlier commit"
		if printf '%s' "$review" | jq -r .body | grep -q 'No open issues'; then
			status "$sha" review success "Copilot: no open issues ($effort)"
		elif [ "$open_threads" = 0 ]; then
			status "$sha" review success "Copilot's comments are all resolved"
		elif [ "$open_threads" = '?' ]; then
			status "$sha" review pending "Copilot's comments could not be read: the next run asks again"
		else
			status "$sha" review pending "Copilot left $open_threads open comment(s): answer and resolve them"
		fi
	fi

	# unit: the files of the hardware paths, without the tests inside them; those the live run reaches apart
	hw=$(printf '%s\n' "$files" | grep -Ev "$testonly" || true)
	loop=$(printf '%s\n' "$hw" | grep -E "$looped" || true)
	rest=$(printf '%s\n' "$hw" | grep -Ev "$looped" || true)
	if printf '%s\n' "$hw" | grep -Eq "$hardware"; then
		case " $labels " in
		*" unit-tested "*) status "$sha" unit success "tried on a unit or released by the maintainer (label unit-tested)" ;;
		*)
			title=$(printf '%s' "$pr" | jq -r .title)
			if ! printf '%s\n' "$hw" | grep -Eq '^(boot|kernel|rootfs)/' &&
				[ "$(ci_job scope)" = success ] && [ "$(ci_kept scope-binaries-differ)" = 0 ]; then
				status "$sha" unit success "the programs for the scope are byte-identical to the base's (job scope)"
			elif ! printf '%s\n' "$rest" | grep -Eq "$live" &&
				! printf '%s\n' "$rest" | grep -E "$hardware" | grep -Evq "$proven" &&
				printf '%s\n' "$title" | grep -Eq '^(Lints|Refactor):' && [ -n "$unchanged" ] &&
				[ "$(ci_job compare)" = success ] && [ "$(ci_kept compare-base)" = 0 ] &&
				[ "$(ci_kept compare-calibrated 0)" = 1 ] &&
				{ [ -z "$loop" ] || [ "$(ci_kept compare-live 0)" = 1 ]; }; then
				status "$sha" unit success "a refactoring the comparison found equal: no run on a unit (ADR 0042, 0073)"
			else
				status "$sha" unit pending "changes what is only proven on a scope: the label unit-tested after a run on a unit"
			fi
			;;
		esac
	else
		status "$sha" unit success "nothing that needs a scope"
	fi
	return $failed
}

case ${1:-} in
--all)
	# each pull request in a run of its own: one that fails leaves the others answered
	missed=
	for n in $(api --paginate "repos/$repo/pulls?state=open" --jq '.[].number'); do
		sh "$0" "$n" || missed="$missed #$n"
	done
	[ -z "$missed" ] || { echo "::error::the gate is not up to date for$missed" >&2; exit 1; }
	;;
--dry) dry=1; one "${2:?number}" ;;
'' | -*) echo "usage: $0 NUMBER | --all | --dry NUMBER" >&2; exit 2 ;;
*) one "$1" ;;
esac
