import { CircleAlert } from "lucide-react";
import type { ComponentProps } from "react";

/**
 * What went wrong. The mark has the color and the words stay in the text's, since the themes'
 * `danger` on the page is too faint to read in light.
 */
export function Problem({ children, ...props }: ComponentProps<"p">) {
	return (
		<p {...props} className="problem">
			{children && (
				<>
					<CircleAlert size={14} />
					<span>{children}</span>
				</>
			)}
		</p>
	);
}
