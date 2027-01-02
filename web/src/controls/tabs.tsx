import { Tabs as BaseTabs } from "@base-ui/react/tabs";
import type { ReactNode } from "react";
import { cx } from "./classes";
import { pickable } from "./rows";

/** Tabs as pills over what the chosen one shows, as those of the desktop's right panel. */
export function Tabs({
	label,
	tabs,
}: {
	label: string;
	tabs: { id: string; name: string; content: ReactNode }[];
}) {
	return (
		<BaseTabs.Root defaultValue={tabs[0]?.id}>
			<BaseTabs.List className="flex gap-1" aria-label={label}>
				{tabs.map(({ id, name }) => (
					<BaseTabs.Tab
						key={id}
						value={id}
						className={cx(
							pickable,
							"min-h-[max(1.5rem,var(--spacing-row)-0.25rem)] px-2 text-xs text-muted-foreground hover:text-foreground",
						)}
					>
						{name}
					</BaseTabs.Tab>
				))}
			</BaseTabs.List>
			{tabs.map(({ id, content }) => (
				<BaseTabs.Panel key={id} value={id}>
					{content}
				</BaseTabs.Panel>
			))}
		</BaseTabs.Root>
	);
}
