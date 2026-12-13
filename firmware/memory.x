/* The STM32F407VG memory map, from RM0090 section 2.3. */
MEMORY
{
  /* Code and constants. The core boots from here, vector table first. */
  FLASH : ORIGIN = 0x08000000, LENGTH = 1024K
  /* SRAM1 and SRAM2, contiguous. DMA can reach both, so they hold everything
     but the fault record. */
  RAM   : ORIGIN = 0x20000000, LENGTH = 128K
  /* CCM RAM. DMA can't reach CCM, start-up leaves CCM alone and a stack
     overflowing down through RAM never gets there, so the fault record takes
     CCM's first 104 bytes. Nothing is placed in RECORD, so no section can
     land on the record. CCMRAM is the rest. */
  RECORD : ORIGIN = 0x10000000, LENGTH = 104
  CCMRAM : ORIGIN = 0x10000068, LENGTH = 65432
}

/* The fault record sits outside the image, so nothing that loads the image
   (a probe, or Renode on every reset) writes over the record. */
__fault_record = ORIGIN(RECORD);
