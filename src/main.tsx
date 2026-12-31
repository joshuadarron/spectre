import { getCurrentWindow } from "@tauri-apps/api/window";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { applyTheme, rememberedTheme } from "./lib/theme";
import { Overlay } from "./overlay/Overlay";
import { Settings } from "./settings/Settings";
import "./styles.css";

// Set before the first render so a window never flashes the wrong theme.
// Each window corrects it once the saved settings arrive.
applyTheme(rememberedTheme());

// One bundle serves both windows; the window's label says which it is.
const isOverlay = getCurrentWindow().label === "overlay";
document.documentElement.dataset.window = isOverlay ? "overlay" : "settings";

createRoot(document.getElementById("root")!).render(
  <StrictMode>{isOverlay ? <Overlay /> : <Settings />}</StrictMode>,
);
