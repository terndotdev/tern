import { Pin, Search } from "lucide-react";
import { useState } from "react";
import { createRoot } from "react-dom/client";
import { Button, IconButton, Tooltips } from "../../src/controls/button";
import { Confirm, Dialog, Menu, Popover } from "../../src/controls/overlays";
import { Problem } from "../../src/controls/problem";
import { Tabs } from "../../src/controls/tabs";
import { Toasts, useToast } from "../../src/controls/toasts";
import "../../src/theme.css";
import "../../src/controls/controls.css";
import "./gallery.css";

/** Every control once, for the tests and the eye. A control that is new goes here too. */
function Gallery() {
	const [dialog, openDialog] = useState(false);
	const [confirm, openConfirm] = useState(false);
	const [done, say] = useState("nothing");
	const toast = useToast();
	return (
		<main>
			<h1>Controls</h1>
			<section>
				<h2>Buttons</h2>
				<Button look="primary">Primary</Button>
				<Button>Outline</Button>
				<Button look="ghost">Ghost</Button>
				<Button look="danger">Danger</Button>
				<Button look="primary" disabled>
					Disabled
				</Button>
				<IconButton icon={Search} label="Search" />
				<IconButton icon={Pin} label="Pin" disabled />
			</section>
			<section>
				<h2>Field</h2>
				<input className="field" aria-label="Name" placeholder="Name" />
				<Problem>The name is taken.</Problem>
			</section>
			<section>
				<h2>Over the page</h2>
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
					<input className="field" aria-label="Title" />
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
			<section>
				<h2>Tabs</h2>
				<Tabs
					label="Views"
					tabs={[
						{ id: "changes", name: "Changes", content: <p>No changes.</p> },
						{ id: "files", name: "Files", content: <p>No files.</p> },
					]}
				/>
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
