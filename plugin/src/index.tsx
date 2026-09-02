import { PanelSection, PanelSectionRow, staticClasses } from "@decky/ui";
import { definePlugin } from "@decky/api";

function Content() {
  return (
    <PanelSection title="Remote UI">
      <PanelSectionRow>Settings arrive in milestone 5.</PanelSectionRow>
    </PanelSection>
  );
}

export default definePlugin(() => ({
  name: "dowser",
  titleView: <div className={staticClasses.Title}>dowser</div>,
  content: <Content />,
  icon: <span>◎</span>,
}));
