import { definePreset } from '@openvue/themes'
import Aura from '@openvue/themes/aura'

// Aura with WCAG AA text in light mode: its emerald-500 primary (2.5:1 on white), red-500
// danger (3.8:1) and slate-500 muted text (4.3:1 on the page background) are too light.
// Dark mode keeps Aura's values except the message colours.
// Inputs and selects only recolour their 1px border on focus; give them the 2px ring buttons have.
const FIELD_RING = { width: '2px', style: 'solid', color: '{primary.color}', offset: '-1px', shadow: 'none' }

export default definePreset(Aura, {
  semantic: {
    focusRing: { width: '2px' },
    colorScheme: {
      light: {
        primary: {
          color: '{primary.700}',
          hoverColor: '{primary.800}',
          activeColor: '{primary.900}',
        },
        text: { mutedColor: '{surface.600}', hoverMutedColor: '{surface.700}' },
        formField: { focusRing: FIELD_RING },
      },
      dark: {
        formField: { focusRing: FIELD_RING },
      },
    },
  },
  components: {
    button: {
      colorScheme: {
        light: {
          root: {
            danger: {
              background: '{red.600}',
              hoverBackground: '{red.700}',
              activeBackground: '{red.800}',
              borderColor: '{red.600}',
              hoverBorderColor: '{red.700}',
              activeBorderColor: '{red.800}',
              focusRing: { color: '{red.600}' },
            },
          },
          outlined: {
            secondary: { color: '{surface.600}' },
            danger: { color: '{red.700}' },
          },
          text: {
            secondary: { color: '{surface.600}' },
            danger: { color: '{red.700}' },
          },
        },
      },
    },
    message: {
      colorScheme: {
        light: {
          error: { color: '{red.700}', outlined: { color: '{red.700}' }, simple: { color: '{red.700}' } },
          warn: { color: '{yellow.800}', outlined: { color: '{yellow.800}' }, simple: { color: '{yellow.800}' } },
          info: { color: '{blue.700}', outlined: { color: '{blue.700}' }, simple: { color: '{blue.700}' } },
          success: { color: '{green.700}', outlined: { color: '{green.700}' }, simple: { color: '{green.700}' } },
        },
        // Aura's 500 shades on their own 16% tint over the dark card come out near 4:1.
        dark: {
          error: { color: '{red.300}', outlined: { color: '{red.300}' }, simple: { color: '{red.300}' } },
          warn: { color: '{yellow.300}', outlined: { color: '{yellow.300}' }, simple: { color: '{yellow.300}' } },
          info: { color: '{blue.300}', outlined: { color: '{blue.300}' }, simple: { color: '{blue.300}' } },
          success: { color: '{green.300}', outlined: { color: '{green.300}' }, simple: { color: '{green.300}' } },
        },
      },
    },
  },
})
