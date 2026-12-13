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

/* The stack runs from _stack_end up to _stack_start, and the guard sits at
   _stack_end. An overflow would write over a static in that range and the
   guard would cover it, so the link fails instead. */
ASSERT(__euninit <= _stack_end || __sdata >= _stack_start, "
ERROR(memory.x): statics lie between _stack_end and _stack_start, in the stack's range");
