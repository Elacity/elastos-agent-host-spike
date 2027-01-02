// The installed Library shows Places beside the folder or behind a button at narrow widths.
export async function libraryPlace(screen, name, wait) {
  await screen.getByRole("toolbar", { name: "Folder tools" }).waitFor({ state: "attached", ...wait });
  const option = screen.getByRole("option", { name: new RegExp(`^${name}\\b`) }).first();
  const places = screen.getByRole("button", { name: "Places", exact: true });
  await option.or(places).first().waitFor(wait);
  if (!await option.isVisible()) await places.click(wait);
  await option.click(wait);
  await screen.getByRole("button", { name, exact: true }).first().waitFor(wait);
}

export function libraryRow(screen, name) {
  const file = name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return screen.getByRole("row", { name: new RegExp(`^${file}(?:\\s|$)`) }).first();
}
