import { ArrowDown, ArrowUp, Pin, Search } from "lucide-react";
import { useState } from "react";
import { createRoot } from "react-dom/client";
import {
	Button,
	IconButton,
	InlineAction,
	Tooltips,
} from "../../src/controls/button";
import { cx } from "../../src/controls/classes";
import { CodeBlock } from "../../src/controls/code-block";
import { Dot } from "../../src/controls/dot";
import { Empty } from "../../src/controls/empty";
import { Field, SearchField } from "../../src/controls/field";
import { Confirm, Dialog, Menu, Popover } from "../../src/controls/overlays";
import { Problem } from "../../src/controls/problem";
import { Count, pickable } from "../../src/controls/rows";
import { Tabs } from "../../src/controls/tabs";
import { Toasts, useToast } from "../../src/controls/toasts";
import { KeyBar } from "../../src/terminal/key-bar";
import { terminalText } from "../../src/terminal/text";
import "./gallery.css";

const group = cx("flex flex-wrap items-center gap-3");
const name = cx("w-full text-muted-foreground");

/** Every control once, for the tests and the eye. A control that is new goes here too. */
function Gallery() {
	const [dialog, openDialog] = useState(false);
	const [confirm, openConfirm] = useState(false);
	const [done, say] = useState("nothing");
	const [query, find] = useState("harbor");
	const [control, holdControl] = useState(false);
	const toast = useToast();
	return (
		<main className="grid max-w-[40rem] gap-6 p-6">
			<h1>Controls</h1>
			<section className={group}>
				<h2 className={name}>Buttons</h2>
				<Button look="primary">Primary</Button>
				<Button>Outline</Button>
				<Button look="ghost">Ghost</Button>
				<Button look="danger">Danger</Button>
				<Button look="primary" disabled>
					Disabled
				</Button>
				<IconButton icon={Search} label="Search" />
				<IconButton icon={Pin} label="Pin" disabled />
				<IconButton look="floating" icon={ArrowDown} label="Down" />
				<IconButton look="primary" icon={ArrowUp} label="Up" />
				<InlineAction strong>Approve</InlineAction>
				<InlineAction>Decline</InlineAction>
			</section>
			<section className={group}>
				<h2 className={name}>Field</h2>
				<Field aria-label="Name" placeholder="Name" />
				<Problem>The name is taken.</Problem>
				<SearchField
					label="Find"
					clear="Clear"
					query={query}
					search={(query) => find(query)}
				/>
			</section>
			<section className={group}>
				<h2 className={name}>Over the page</h2>
				<Menu
					trigger={<Button>Menu</Button>}
					groups={[
						[
							{ label: "Rename", act: () => say("renamed") },
							{ label: "Archive", act: () => say("archived"), disabled: true },
						],
						[],
						[
							{
								label: "Delete",
								note: "It cannot be brought back.",
								act: () => say("deleted"),
							},
						],
					]}
				/>
				<Popover trigger={<Button>Popover</Button>} label="Details">
					<p>Some details.</p>
				</Popover>
				<Button onClick={() => openDialog(true)}>Dialog</Button>
				<Dialog
					open={dialog}
					close={() => openDialog(false)}
					title="Rename thread"
					actions={
						<Button look="primary" onClick={() => openDialog(false)}>
							Save
						</Button>
					}
				>
					<Field aria-label="Title" />
				</Dialog>
				<Button onClick={() => openConfirm(true)}>Confirm</Button>
				<Confirm
					open={confirm}
					close={() => openConfirm(false)}
					title="Delete this thread?"
					body="It cannot be brought back."
					cancel="Cancel"
					confirm="Delete"
					danger
					act={() => say("confirmed")}
				/>
				<Button onClick={() => toast("Saved", "The file is on the server.")}>
					Toast
				</Button>
			</section>
			<section className={group}>
				<h2 className={name}>Tabs</h2>
				<Tabs
					label="Views"
					tabs={[
						{ id: "changes", name: "Changes", content: <p>No changes.</p> },
						{ id: "files", name: "Files", content: <p>No files.</p> },
					]}
				/>
			</section>
			<section className={group}>
				<h2 className={name}>Rows</h2>
				<div className="w-full">
					<button
						type="button"
						className={cx(pickable, "flex w-full p-2")}
						aria-current="page"
					>
						Open row <Count>{1}</Count>
					</button>
					<button type="button" className={cx(pickable, "flex w-full p-2")}>
						Another row <Count>{2}</Count>
					</button>
				</div>
			</section>
			<section className={group}>
				<h2 className={name}>Keys for a terminal</h2>
				<div className="w-full">
					<KeyBar
						text={terminalText.en}
						control={control}
						holdControl={holdControl}
						press={say}
					/>
				</div>
			</section>
			<section className={group}>
				<h2 className={name}>What is shown</h2>
				<Dot color="info" />
				<Dot color="success" />
				<Dot color="warning" />
				<Dot color="danger" />
				<CodeBlock>cargo test</CodeBlock>
				<Empty>Nothing here yet.</Empty>
			</section>
			<output>{done}</output>
		</main>
	);
}

const root = document.getElementById("root");
if (root) {
	createRoot(root).render(
		<Toasts close="Close">
			<Tooltips>
				<Gallery />
			</Tooltips>
		</Toasts>,
	);
}
