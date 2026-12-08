/* The STM32F407VG memory map, from RM0090 section 2.3. */
MEMORY
{
  /* Code and constants. The core boots from here, vector table first. */
  FLASH : ORIGIN = 0x08000000, LENGTH = 1024K
  /* SRAM1 and SRAM2, contiguous. DMA can reach it, so it holds everything
     but the fault record. */
  RAM   : ORIGIN = 0x20000000, LENGTH = 128K
  /* CCM RAM. DMA can't reach it, start-up leaves it alone and a stack
     overflowing down through RAM can't reach it, so the fault record lives
     here. */
  CCMRAM : ORIGIN = 0x10000000, LENGTH = 64K
}

/* The fault record sits outside the image, so nothing that loads the image
   (a probe, or Renode on every reset) writes over it. */
__fault_record = ORIGIN(CCMRAM);
