/** The app's icons: one set, drawn on a 24 grid with a 1.5 stroke, coloured by the text around them. */
const PATHS = {
  library: <><rect x="4" y="4" width="7" height="7" rx="1.5" /><rect x="13" y="4" width="7" height="7" rx="1.5" /><rect x="4" y="13" width="7" height="7" rx="1.5" /><rect x="13" y="13" width="7" height="7" rx="1.5" /></>,
  browser: <><circle cx="12" cy="12" r="8.5" /><path d="M3.5 12h17" /><path d="M12 3.5c2.6 2.4 3.9 5.2 3.9 8.5s-1.3 6.1-3.9 8.500c-2.6-2.4-3.9-5.2-3.9-8.500s1.3-6.1 3.9-8.500z" /></>,
  downloads: <><path d="M12 4v11" /><path d="M7.5 10.5 12 15l4.5-4.5" /><path d="M5 19.500h14" /></>,
  devices: <><path d="M4 8.500h15" /><path d="M15.5 5 19 8.5 15.5 12" /><path d="M20 15.500H5" /><path d="M8.5 12 5 15.5 8.5 19" /></>,
  proton: <><path d="M9.5 3.500h5" /><path d="M10.5 3.500v5.500L5 18.200a1.5 1.5 0 0 0 1.3 2.300h11.400a1.5 1.5 0 0 0 1.3-2.300L13.5 9V3.5" /><path d="M7.8 14.500h8.4" /></>,
  settings: <><path d="M4 7h9" /><path d="M17 7h3" /><circle cx="15" cy="7" r="2" /><path d="M4 17h3" /><path d="M11 17h9" /><circle cx="9" cy="17" r="2" /></>,
  about: <><circle cx="12" cy="12" r="8.5" /><path d="M12 11v5.5" /><path d="M12 7.700v.1" /></>,
  close: <><path d="M6 6l12 12" /><path d="M18 6 6 18" /></>,
  back: <><path d="M19 12H5" /><path d="M11 6l-6 6 6 6" /></>,
  forward: <><path d="M5 12h14" /><path d="M13 6l6 6-6 6" /></>,
  reload: <><path d="M19.5 12a7.5 7.5 0 1 1-2.2-5.3" /><path d="M19.5 4.500v4h-4" /></>,
  home: <><path d="M4 11.5 12 4.500l8 7" /><path d="M6.5 10v9.500h11V10" /></>,
  shield: <><path d="M12 3.5 5 6v5.500c0 4.2 2.8 7.3 7 9 4.2-1.7 7-4.8 7-9V6l-7-2.500z" /></>,
  bolt: <><path d="M13 3.5 5.5 13.500H12l-1 7 7.5-10H12l1-7z" /></>,
  menu: <><path d="M4.5 7h15" /><path d="M4.5 12h15" /><path d="M4.5 17h15" /></>,
  plus: <><path d="M12 5v14" /><path d="M5 12h14" /></>,
  prev: <><path d="M14.5 6l-6 6 6 6" /></>,
  next: <><path d="M9.5 6l6 6-6 6" /></>,
  play: <><path d="M8 5.500v13l10.5-6.500L8 5.500z" /></>,
  stop: <><rect x="6.5" y="6.5" width="11" height="11" rx="1.5" /></>,
} as const;

export type IconName = keyof typeof PATHS;

/** Decorative by default: the button or link it sits in carries the name. */
export default function Icon({ name }: { name: IconName }) {
  return (
    <svg className="icon" viewBox="0 0 24 24" aria-hidden="true" focusable="false">
      {PATHS[name]}
    </svg>
  );
}
