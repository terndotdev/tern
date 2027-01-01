import { Tabs as BaseTabs } from "@base-ui/react/tabs";
import type { ReactNode } from "react";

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
			<BaseTabs.List className="tabs" aria-label={label}>
				{tabs.map(({ id, name }) => (
					<BaseTabs.Tab key={id} value={id} className="pickable tab">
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
