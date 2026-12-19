       IDENTIFICATION DIVISION.
       PROGRAM-ID. RECORDS.
       ENVIRONMENT DIVISION.
       INPUT-OUTPUT SECTION.
       FILE-CONTROL.
           SELECT F ASSIGN TO "f.dat" ORGANIZATION LINE SEQUENTIAL.
       DATA DIVISION.
       FILE SECTION.
       FD F.
       01 HDR-REC.
          05 HDR-TYPE  PIC X.
          05 HDR-NAME  PIC X(9).
       01 DTL-REC.
          05 DTL-TYPE  PIC X.
          05 DTL-QTY   PIC 9(5).
          05 DTL-PRICE PIC 9(4).
       WORKING-STORAGE SECTION.
       01 WS-TOTAL     PIC 9(9) VALUE 0.
       01 WS-SAVE.
          05 WS-S-QTY  PIC 9(5).
       01 WS-COPY      PIC 9(5).
       PROCEDURE DIVISION.
       MAIN-PARA.
           OPEN OUTPUT F
           MOVE "H" TO HDR-TYPE
           MOVE "WIDGETS" TO HDR-NAME
      *    error: the detail record's numbers are the header's text
           MULTIPLY DTL-QTY BY DTL-PRICE GIVING WS-TOTAL
      *    the bad value travels with a MOVE
           MOVE DTL-QTY TO WS-COPY
           ADD WS-COPY TO WS-TOTAL
           WRITE HDR-REC
           CLOSE F
      *    fine: READ fills the record from the file
           OPEN INPUT F
           READ F AT END CONTINUE END-READ
           ADD DTL-QTY TO WS-TOTAL
           CLOSE F
           STOP RUN.
